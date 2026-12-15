use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::{net::UnixStream, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use dbot_core::{Event, MissionId, MissionKind, Phase, WsId};
use dbotd::{paths::Paths, workspace::Workspace};
use gpui::SharedString;
use notify::{RecursiveMode, Watcher};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub const HISTORY_LIMIT: usize = 200;

#[derive(Deserialize)]
pub struct WorkspaceView {
    #[serde(flatten)]
    pub config: Workspace,
    pub busy: bool,
}

#[derive(Deserialize)]
pub struct MissionView {
    pub id: MissionId,
    pub workspace: Option<WsId>,
    pub kind: MissionKind,
    pub title: SharedString,
    pub phase: Phase,
}

#[derive(Deserialize, PartialEq, Eq)]
pub struct ChatMessage {
    pub ts: u64,
    pub role: Box<str>,
    pub text: SharedString,
    pub mission: Option<MissionId>,
    #[serde(default)]
    pub files: Vec<PathBuf>,
}

#[derive(Deserialize)]
pub struct Snapshot {
    pub workspaces: Vec<WorkspaceView>,
    pub missions: Vec<MissionView>,
}

#[derive(Deserialize)]
pub struct MissionEvent {
    pub mission: MissionId,
    pub event: Event,
}

#[derive(Deserialize)]
#[serde(tag = "t")]
pub enum Notice {
    WorkspaceChanged { workspace: WorkspaceView },
    WorkspaceDeleted { id: WsId },
    LeadBusy { workspace: WsId, busy: bool },
    Chat { workspace: WsId, msg: ChatMessage },
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum Frame {
    Snapshot(Snapshot),
    Mission(MissionEvent),
    Notice(Notice),
}

#[derive(Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request<'a> {
    Subscribe,
    ChatHistory {
        workspace: WsId,
        limit: usize,
    },
    Chat {
        workspace: WsId,
        text: &'a str,
        files: &'a [&'a Path],
    },
}

#[derive(Deserialize)]
struct Response {
    ok: bool,
    error: Option<String>,
}

impl Response {
    fn check(self) -> Result<(), String> {
        if self.ok {
            Ok(())
        } else {
            Err(self.error.unwrap_or_else(|| "엔진 요청 실패".to_owned()))
        }
    }
}

fn send(sock: &mut UnixStream, req: Request<'_>) -> io::Result<()> {
    serde_json::to_writer(&mut *sock, &req)?;
    sock.write_all(b"\n")
}

fn request<T: DeserializeOwned>(socket: &Path, req: Request<'_>) -> Result<T, String> {
    let result = (|| -> io::Result<T> {
        let mut sock = UnixStream::connect(socket)?;
        let timeout = Some(Duration::from_secs(5));
        sock.set_read_timeout(timeout)?;
        sock.set_write_timeout(timeout)?;
        send(&mut sock, req)?;
        let mut line = String::new();
        BufReader::new(sock).read_line(&mut line)?;
        Ok(serde_json::from_str(&line)?)
    })();
    result.map_err(|err| format!("엔진: {err}"))
}

pub fn history(socket: &Path, workspace: WsId) -> Result<Vec<ChatMessage>, String> {
    #[derive(Deserialize)]
    struct History {
        #[serde(flatten)]
        response: Response,
        #[serde(default)]
        messages: Vec<ChatMessage>,
    }
    let reply: History = request(
        socket,
        Request::ChatHistory {
            workspace,
            limit: HISTORY_LIMIT,
        },
    )?;
    reply.response.check()?;
    Ok(reply.messages)
}

pub fn chat(socket: &Path, workspace: WsId, text: &str, files: &[&Path]) -> Result<(), String> {
    let reply: Response = request(
        socket,
        Request::Chat {
            workspace,
            text,
            files,
        },
    )?;
    reply.check()
}

pub fn subscribe(paths: Paths) -> async_channel::Receiver<Result<Frame, String>> {
    let (frames, recv) = async_channel::bounded(32);
    std::thread::spawn(move || {
        if let Err(err) = stream(&paths.socket, &frames) {
            let _ = frames.send_blocking(Err(err.to_string()));
        }
    });
    recv
}

fn stream(socket: &Path, frames: &async_channel::Sender<Result<Frame, String>>) -> io::Result<()> {
    let parent = socket.parent().ok_or(io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(parent)?;
    let (wake, updates) = mpsc::sync_channel(1);
    let watched = socket.to_owned();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if event.is_ok_and(|ev| ev.paths.contains(&watched)) {
            let _ = wake.try_send(());
        }
    })
    .map_err(io::Error::other)?;
    watcher
        .watch(parent, RecursiveMode::NonRecursive)
        .map_err(io::Error::other)?;

    let mut try_start = true;
    let mut line = String::new();
    loop {
        match UnixStream::connect(socket) {
            Ok(mut sock) => {
                try_start = false;
                send(&mut sock, Request::Subscribe)?;
                let mut reader = BufReader::new(sock);
                loop {
                    line.clear();
                    if !matches!(reader.read_line(&mut line), Ok(1..)) {
                        break;
                    }
                    if let Ok(frame) = serde_json::from_str(&line)
                        && frames.send_blocking(Ok(frame)).is_err()
                    {
                        return Ok(());
                    }
                }
                if frames
                    .send_blocking(Err("엔진 연결이 끊겼습니다".into()))
                    .is_err()
                {
                    return Ok(());
                }
                // Reconnect immediately if the socket now refers to a replacement daemon.
                continue;
            }
            Err(err)
                if try_start
                    && matches!(
                        err.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
            {
                try_start = false;
                start()?;
            }
            Err(_) => {}
        }
        if updates.recv().is_err() {
            return Ok(());
        }
    }
}

fn start() -> io::Result<()> {
    let adjacent = std::env::current_exe()?.with_file_name("dbot");
    let installed = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|p| p.join(".local/bin/dbot"));
    let dbot = std::iter::once(adjacent)
        .chain(installed)
        .find(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("dbot"));
    let mut child = Command::new(dbot)
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    // Reap an engine that fails to start without tying its lifetime to this window.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
