use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use dbot_core::{BackendKind, MissionId, SessionId, TaskId, WsId};
use dbotd::{
    paths::Paths,
    workspace::{Effort, LeadAgent, Workspace},
};
use gpui::SharedString;
use notify::{RecursiveMode, Watcher};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::mission::{MissionEvent, MissionView};

pub const HISTORY_LIMIT: usize = 200;
/// Archived finished missions kept in the 기록 list, newest first.
pub const MISSION_HISTORY_LIMIT: usize = 30;

#[derive(Deserialize)]
pub struct WorkspaceView {
    #[serde(flatten)]
    pub config: Workspace,
    pub busy: bool,
    pub queued: usize,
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

/// An agent session in dbot mode (`dbot session attach`).
#[derive(Deserialize)]
pub struct SessionView {
    pub harness: Box<str>,
    pub id: Box<str>,
    pub cwd: Box<str>,
}

#[derive(Deserialize)]
pub struct Snapshot {
    pub workspaces: Vec<WorkspaceView>,
    pub missions: Vec<MissionView>,
    pub backend: BackendKind,
    #[serde(default)]
    pub history: Vec<MissionView>,
    #[serde(default)]
    pub sessions: Vec<SessionView>,
    #[serde(default)]
    pub reviewer: Option<Pick>,
    #[serde(default)]
    pub worker: Option<Pick>,
}

/// The agent and model of the review roles or of the worker roles; `agents` (only in a
/// snapshot or a reply to setting it) lists what can be chosen. Empty model = the
/// agent's default.
#[derive(Clone, Default, Deserialize)]
pub struct Pick {
    pub agent: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub agents: Vec<String>,
}

#[derive(Deserialize)]
pub struct Activity {
    pub activity: SessionId,
}

#[derive(Deserialize)]
#[serde(tag = "t")]
pub enum Notice {
    WorkspaceChanged {
        workspace: WorkspaceView,
    },
    WorkspaceDeleted {
        id: WsId,
    },
    LeadBusy {
        workspace: WsId,
        busy: bool,
        queued: usize,
    },
    Chat {
        workspace: WsId,
        msg: ChatMessage,
    },
    MissionDeleted {
        id: MissionId,
    },
    Sessions {
        sessions: Vec<SessionView>,
    },
    Reviewer {
        reviewer: Pick,
    },
    Worker {
        worker: Pick,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum Frame {
    Snapshot(Snapshot),
    Mission(MissionEvent),
    Notice(Notice),
    Activity(Activity),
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

#[derive(Serialize)]
pub struct WorkspaceSettings {
    pub name: String,
    pub notes: String,
    pub context_files: Vec<PathBuf>,
    pub lead_agent: LeadAgent,
    pub effort: Effort,
    pub model: String,
}

#[derive(Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Operation {
    WsCreate {
        cwd: String,
        branch: Option<String>,
        #[serde(flatten)]
        settings: WorkspaceSettings,
    },
    WsUpdate {
        id: WsId,
        #[serde(flatten)]
        settings: WorkspaceSettings,
    },
    WsDelete {
        id: WsId,
    },
    ChatStop {
        workspace: WsId,
    },
    Approve {
        mission: MissionId,
    },
    Reject {
        mission: MissionId,
        reason: String,
    },
    Cancel {
        mission: MissionId,
    },
    Remove {
        missions: Vec<MissionId>,
    },
    Retry {
        task: TaskId,
        #[serde(skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    Answer {
        task: TaskId,
        text: SharedString,
    },
    Send {
        task: TaskId,
        text: SharedString,
        files: Vec<PathBuf>,
    },
    Tail {
        session: SessionId,
    },
    Open {
        session: SessionId,
    },
    Usage {
        refresh: bool,
    },
    Models {
        refresh: bool,
    },
    Reviewer {
        agent: String,
        model: String,
    },
    Worker {
        agent: String,
        model: String,
    },
}

#[derive(Deserialize)]
pub struct Model {
    pub selector: String,
}

#[derive(Deserialize)]
pub struct Quota {
    pub label: String,
    pub provider: String,
    pub account: Option<String>,
    pub used: f32,
    pub resets_at: Option<u64>,
}

#[derive(Deserialize)]
pub struct Reply {
    #[serde(flatten)]
    response: Response,
    pub workspace: Option<WorkspaceView>,
    pub bytes: Option<String>,
    #[serde(default)]
    pub models: Vec<Model>,
    pub reviewer: Option<Pick>,
    pub worker: Option<Pick>,
    #[serde(default)]
    pub items: Vec<Quota>,
}

pub fn act(socket: &Path, op: Operation) -> Result<Reply, String> {
    let timeout = if matches!(op, Operation::Usage { .. } | Operation::Models { .. }) {
        Duration::from_secs(dbotd::usage::FETCH_TIMEOUT_SECS + 2)
    } else {
        Duration::from_secs(5)
    };
    let reply: Reply = request_timed(socket, op, timeout)?;
    reply.response.check()?;
    Ok(reply)
}

#[derive(Deserialize)]
struct Response {
    ok: bool,
    error: Option<String>,
}

impl Response {
    fn check(&self) -> Result<(), String> {
        if self.ok {
            Ok(())
        } else {
            Err(self
                .error
                .clone()
                .unwrap_or_else(|| "엔진 요청 실패".to_owned()))
        }
    }
}

fn send(sock: &mut UnixStream, req: impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *sock, &req)?;
    sock.write_all(b"\n")
}

fn request<T: DeserializeOwned>(socket: &Path, req: impl Serialize) -> Result<T, String> {
    request_timed(socket, req, Duration::from_secs(5))
}

fn request_timed<T: DeserializeOwned>(
    socket: &Path,
    req: impl Serialize,
    timeout: Duration,
) -> Result<T, String> {
    let result = (|| -> io::Result<T> {
        let mut sock = UnixStream::connect(socket)?;
        sock.set_read_timeout(Some(timeout))?;
        sock.set_write_timeout(Some(Duration::from_secs(5)))?;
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

pub fn subscribe(
    paths: Paths,
    runtime: crate::runtime::Runtime,
) -> async_channel::Receiver<Result<Frame, String>> {
    let (frames, recv) = async_channel::bounded(32);
    std::thread::spawn(move || {
        if let Err(err) = stream(&paths.socket, &frames, runtime) {
            let _ = frames.send_blocking(Err(err.to_string()));
        }
    });
    recv
}

fn stream(
    socket: &Path,
    frames: &async_channel::Sender<Result<Frame, String>>,
    runtime: crate::runtime::Runtime,
) -> io::Result<()> {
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
                if let Err(error) = runtime.ensure(socket)
                    && frames.send_blocking(Err(error)).is_err()
                {
                    return Ok(());
                }
            }
            Err(_) => {}
        }
        if updates.recv().is_err() {
            return Ok(());
        }
    }
}
