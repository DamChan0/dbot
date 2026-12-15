//! Dbot GUI shell: relays the dbotd `subscribe` stream to the webview and forwards the
//! few user actions (approve/reject/answer/cancel/open) plus `tail`. No polling: the stream
//! pushes every change, and a dropped daemon is re-joined when its socket reappears.

use std::borrow::Cow;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, Once, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dbot_core::{MissionId, TaskId};
use dbotd::paths::Paths;
use notify::{RecursiveMode, Watcher};
use serde_json::Value;
use tauri::ipc::InvokeBody;
use tauri::{AppHandle, Emitter, Manager, State};

/// Every line the daemon streams (snapshot first, then events/activity), as raw JSON text.
const LINE: &str = "dbot:line";
const CONNECTED: &str = "dbot:connected";
const DISCONNECTED: &str = "dbot:disconnected";

fn stream(app: AppHandle, paths: Paths) {
    // Wake on socket (re)creation instead of retrying on a timer.
    let (tx, rx) = mpsc::channel();
    let sock = paths.socket.clone();
    let mut watcher = notify::recommended_watcher(move |r: notify::Result<notify::Event>| {
        if r.is_ok_and(|e| e.paths.contains(&sock)) {
            let _ = tx.send(());
        }
    })
    .ok();
    if let (Some(w), Some(dir)) = (watcher.as_mut(), paths.socket.parent()) {
        let _ = std::fs::create_dir_all(dir);
        let _ = w.watch(dir, RecursiveMode::NonRecursive);
    }
    let mut line = String::new();
    loop {
        if let Ok(mut s) = UnixStream::connect(&paths.socket)
            && s.write_all(b"{\"op\":\"subscribe\"}\n").is_ok()
        {
            let _ = app.emit(CONNECTED, ());
            let mut r = BufReader::new(s);
            loop {
                line.clear();
                match r.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let _ = app.emit(LINE, line.trim_end());
                    }
                }
            }
            let _ = app.emit(DISCONNECTED, ());
        }
        // The long timeout only covers a watcher that failed to start.
        let _ = rx.recv_timeout(Duration::from_secs(30));
        while rx.try_recv().is_ok() {}
    }
}

/// One request/response round trip. Only the operations the GUI is allowed to perform.
/// Async so a slow reply (`usage` shells out) never blocks the UI thread.
#[tauri::command]
async fn request(paths: State<'_, Paths>, req: Value) -> Result<Value, String> {
    let op = req["op"].as_str().unwrap_or_default();
    if !matches!(
        op,
        "approve"
            | "reject"
            | "answer"
            | "send"
            | "cancel"
            | "retry"
            | "tail"
            | "open"
            | "ws_create"
            | "ws_update"
            | "ws_delete"
            | "chat"
            | "chat_stop"
            | "chat_history"
            | "usage"
            | "models"
    ) {
        return Err(format!("operation {op:?} is not available in the GUI"));
    }
    let sock = paths.socket.clone();
    tauri::async_runtime::spawn_blocking(move || roundtrip(&sock, &req))
        .await
        .map_err(|e| e.to_string())?
}

fn roundtrip(sock: &Path, req: &Value) -> Result<Value, String> {
    let mut s = UnixStream::connect(sock).map_err(|e| format!("dbotd: {e}"))?;
    // `usage` and `models` shell out to omp (up to 30 s in the engine).
    s.set_read_timeout(Some(Duration::from_secs(40)))
        .map_err(|e| e.to_string())?;
    writeln!(s, "{req}").map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(s)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
    if v["ok"] == false {
        return Err(v["error"].as_str().unwrap_or("error").to_string());
    }
    Ok(v)
}

mod attachments;

/// The prompt a task's worker received (read-only, size-capped).
#[tauri::command]
fn prompt(paths: State<'_, Paths>, mission: u32, task: u32) -> Result<String, String> {
    let path = paths
        .task_dir(MissionId(mission), TaskId(task))
        .join("prompt.md");
    let mut text = String::new();
    std::fs::File::open(&path)
        .and_then(|f| f.take(256 * 1024).read_to_string(&mut text))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(text)
}

/// Mirrored by `MAX_ATTACHMENT` in `src/lib/AttachmentDraft.svelte`.
const MAX_ATTACHMENT: usize = 20 * 1024 * 1024;

/// Writes `bytes` to a new file in `dir`. `name` can only ever be a plain file name: the
/// allowed characters exclude separators, and the timestamp prefix leaves no `.`/`..`.
fn write_attachment(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-');
    if name.is_empty() || name.len() > 128 || !name.bytes().all(plain) {
        return Err(format!("첨부 파일 이름 {name:?}을 쓸 수 없습니다"));
    }
    if bytes.len() > MAX_ATTACHMENT {
        return Err("첨부는 20 MiB까지 가능합니다".into());
    }
    let held = open_real_dir(dir)?;
    let ticks = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let file = format!("{ticks}-{name}");
    create_in(&held, dir, &file, bytes)
}

/// Opens `dir` (creating it) and proves the handle is the directory itself, not the target of
/// a symlink planted there by an agent working in the session: the path must be a real
/// directory and the same inode as the handle.
fn open_real_dir(dir: &Path) -> Result<std::fs::File, String> {
    use std::os::unix::fs::MetadataExt;
    let err = |e: std::io::Error| format!("{}: {e}", dir.display());
    match std::fs::create_dir(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(err(e)),
        _ => {}
    }
    let held = std::fs::File::open(dir).map_err(err)?;
    let (h, p) = (
        held.metadata().map_err(err)?,
        dir.symlink_metadata().map_err(err)?,
    );
    if !p.is_dir() || (h.dev(), h.ino()) != (p.dev(), p.ino()) {
        return Err(format!("{}: 폴더가 아닙니다", dir.display()));
    }
    Ok(held)
}

/// Creates `file` inside the directory `held` refers to and returns where it really landed.
/// Going through the handle (not the path `dir`) means replacing `dir` with a symlink after the
/// check cannot move the write, and the returned path follows the handle too, so a rename of
/// `dir` after the write cannot point the UI or the lead at a different file.
fn create_in(held: &std::fs::File, dir: &Path, file: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let err = |e: std::io::Error| format!("{}: {e}", dir.join(file).display());
    #[cfg(target_os = "linux")]
    let handle = {
        use std::os::fd::AsRawFd;
        PathBuf::from(format!("/proc/self/fd/{}", held.as_raw_fd()))
    };
    // ponytail: no /proc elsewhere, so the path is used and the check-to-create window stays;
    // openat(2) through libc closes it if the app ever ships off Linux.
    #[cfg(not(target_os = "linux"))]
    let handle = {
        let _ = held;
        dir.to_path_buf()
    };
    // `create_new`: never overwrite an attachment an earlier message points at, and never
    // follow a symlink in the last component.
    std::fs::File::create_new(handle.join(file))
        .and_then(|mut f| f.write_all(bytes))
        .map_err(err)?;
    #[cfg(target_os = "linux")]
    let dir = std::fs::read_link(&handle).map_err(err)?;
    Ok(dir.join(file))
}

/// Writes pasted data to the runtime paste directory. `name` is an IPC header.
#[tauri::command]
fn save_attachment(
    paths: State<'_, Paths>,
    request: tauri::ipc::Request<'_>,
) -> Result<String, String> {
    let header = |k: &str| {
        request
            .headers()
            .get(k)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    };
    let dir = paste_dir(&paths)?;
    let bytes: Cow<[u8]> = match request.body() {
        InvokeBody::Raw(b) => Cow::Borrowed(b),
        // Where the webview cannot send a request body, Tauri falls back to a JSON number array.
        InvokeBody::Json(v) => v
            .as_array()
            .and_then(|a| {
                a.iter()
                    .map(|n| n.as_u64().and_then(|n| u8::try_from(n).ok()))
                    .collect::<Option<Vec<u8>>>()
            })
            .map(Cow::Owned)
            .ok_or("첨부 데이터를 읽지 못했습니다")?,
    };
    let path = write_attachment(&dir, header("name"), &bytes)?;
    Ok(path.to_string_lossy().into_owned())
}

fn paste_dir(paths: &Paths) -> Result<PathBuf, String> {
    let run = paths.socket.parent().ok_or("런타임 폴더가 없습니다")?;
    let dbot = run.join("dbot");
    open_real_dir(&dbot)?;
    Ok(dbot.join("paste"))
}

/// What the system clipboard holds that a message can carry: copied files as their paths,
/// else an image as PNG bytes.
type Clip = Result<(Vec<String>, Option<Vec<u8>>), String>;

/// Main thread only (GTK). Asks without waiting: a slow clipboard owner must not freeze the
/// window, so `done` runs from the main loop once the owner has answered.
#[cfg(target_os = "linux")]
fn request_clipboard(done: impl FnOnce(Clip) + 'static) {
    use gtk::glib;
    gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD).request_uris(move |cb, uris| {
        let files: Vec<String> = uris
            .iter()
            .filter_map(|u| glib::filename_from_uri(u).ok())
            .map(|(p, _)| p.to_string_lossy().into_owned())
            .collect();
        if !files.is_empty() {
            return done(Ok((files, None)));
        }
        cb.request_image(move |_, img| {
            let png = img.map(|i| i.save_to_bufferv("png", &[]).map_err(|e| e.to_string()));
            done(png.transpose().map(|png| (files, png)));
        });
    });
}

#[cfg(not(target_os = "linux"))]
fn request_clipboard(done: impl FnOnce(Clip) + 'static) {
    done(Ok((Vec::new(), None)));
}

/// WebKitGTK's paste event hands the page neither a clipboard image nor copied files, so the
/// page asks here instead. Returns the paths to attach (none when the clipboard has neither).
/// `async`: runs off the main thread, which must stay free to deliver the clipboard answer
/// this waits for.
#[tauri::command(async)]
fn paste_attachments(app: AppHandle, paths: State<'_, Paths>) -> Result<Vec<String>, String> {
    let dir = paste_dir(&paths)?;
    let (tx, rx) = mpsc::channel();
    app.run_on_main_thread(move || {
        request_clipboard(move |clip| {
            let _ = tx.send(clip);
        })
    })
    .map_err(|e| e.to_string())?;
    let (files, image) = rx.recv().map_err(|e| e.to_string())??;
    match image {
        Some(png) => Ok(vec![
            write_attachment(&dir, "clipboard.png", &png)?
                .to_string_lossy()
                .into_owned(),
        ]),
        None => Ok(files),
    }
}

/// Called by the page once its listeners exist, so the snapshot line cannot be missed.
// ponytail: starts once per process; a webview reload keeps no state until restart.
#[tauri::command]
fn start(app: AppHandle, paths: State<'_, Paths>) {
    static STARTED: Once = Once::new();
    let paths = paths.inner().clone();
    STARTED.call_once(|| {
        std::thread::Builder::new()
            .name("dbot-stream".into())
            .spawn(move || stream(app, paths))
            .expect("spawn stream thread");
    });
}

/// The `dbot` binary that starts the engine: next to this app, `~/.local/bin`, then `$PATH`.
fn dbot_bin() -> std::path::PathBuf {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("dbot")));
    let local =
        std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/bin/dbot"));
    [beside, local]
        .into_iter()
        .flatten()
        .find(|p| p.is_file())
        .unwrap_or_else(|| "dbot".into())
}

/// The engine process this app started (an engine started elsewhere is never touched).
#[derive(Default)]
struct Engine(Mutex<Option<Child>>);

fn spawn_engine(eng: &Engine, paths: &Paths, fake: bool) -> Result<(), String> {
    let mut c = Command::new(dbot_bin());
    c.arg("daemon");
    if fake {
        c.arg("--fake");
    }
    // Detached: its own process group and no stdio, so it outlives this window.
    let child = c
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("dbot daemon을 시작하지 못했습니다: {e}"))?;
    *eng.0.lock().map_err(|e| e.to_string())? = Some(child);
    // Wait for the socket instead of guessing a delay.
    for _ in 0..50 {
        if UnixStream::connect(&paths.socket).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("엔진이 5초 안에 응답하지 않았습니다".into())
}

/// Starts `dbot daemon` once if nothing listens on the socket.
#[tauri::command]
async fn engine_ensure(
    paths: State<'_, Paths>,
    eng: State<'_, Engine>,
    fake: bool,
) -> Result<(), String> {
    if UnixStream::connect(&paths.socket).is_ok() {
        return Ok(());
    }
    spawn_engine(&eng, &paths, fake)
}

/// Restarts the engine this app started (fake-mode toggle).
#[tauri::command]
async fn engine_restart(
    paths: State<'_, Paths>,
    eng: State<'_, Engine>,
    fake: bool,
) -> Result<(), String> {
    let old = eng.0.lock().map_err(|e| e.to_string())?.take();
    let Some(mut old) = old else {
        return Err("이 엔진은 앱 밖에서 시작되어 여기서 재시작할 수 없습니다".into());
    };
    let _ = old.kill();
    let _ = old.wait();
    let _ = std::fs::remove_file(&paths.socket);
    spawn_engine(&eng, &paths, fake)
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            // wry turns WebKitGTK preedit off, so fcitx5 draws the syllable being composed
            // (Hangul) in its own popup: a white box under the field. Compose inline instead.
            #[cfg(target_os = "linux")]
            if let Some(w) = app.get_webview_window("main") {
                w.with_webview(|wv| {
                    use webkit2gtk::{InputMethodContextExt, WebViewExt};
                    if let Some(ctx) = wv.inner().input_method_context() {
                        ctx.set_enable_preedit(true);
                    }
                })?;
            }
            Ok(())
        })
        .manage(Paths::from_env())
        .manage(Engine::default())
        .invoke_handler(tauri::generate_handler![
            start,
            request,
            prompt,
            save_attachment,
            paste_attachments,
            attachments::attachment_previews,
            attachments::open_attachment,
            engine_ensure,
            engine_restart
        ])
        .run(tauri::generate_context!())
        .expect("error while running Dbot GUI");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_stays_in_its_dir_and_under_the_cap() {
        let dir = std::env::temp_dir().join(format!("dbot-gui-att-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let path = write_attachment(&dir, "image.png", b"png").unwrap();
        assert_eq!(path.parent(), Some(dir.as_path()));
        assert!(path.to_string_lossy().ends_with("-image.png"));
        assert_eq!(std::fs::read(&path).unwrap(), b"png");

        for bad in [
            "",
            "../x.png",
            "a/b.png",
            "/etc/passwd",
            "a\\b",
            "한글.png",
            "a b",
        ] {
            assert!(write_attachment(&dir, bad, b"x").is_err(), "{bad:?}");
        }
        assert!(write_attachment(&dir, "big.bin", &vec![0; MAX_ATTACHMENT + 1]).is_err());
        assert!(write_attachment(&dir, "max.bin", &vec![0; MAX_ATTACHMENT]).is_ok());

        // A symlinked attachments dir is refused and nothing lands in its target.
        let link = dir.join("link");
        std::os::unix::fs::symlink(std::env::temp_dir(), &link).unwrap();
        assert!(write_attachment(&link, "escape.png", b"x").is_err());
        std::fs::remove_file(&link).unwrap();

        // The write is tied to the checked directory: swapping the path for a symlink after
        // the check still lands the file in the directory that was checked.
        let (real, moved, bait) = (dir.join("real"), dir.join("moved"), dir.join("bait"));
        std::fs::create_dir(&bait).unwrap();
        let held = open_real_dir(&real).unwrap();
        std::fs::rename(&real, &moved).unwrap();
        std::os::unix::fs::symlink(&bait, &real).unwrap();
        let landed = create_in(&held, &real, "raced.png", b"x").unwrap();
        assert!(moved.join("raced.png").is_file());
        assert_eq!(landed, moved.join("raced.png"), "the returned path is where it landed");
        assert_eq!(std::fs::read_dir(&bait).unwrap().count(), 0);
        for p in [&moved, &bait] {
            std::fs::remove_dir_all(p).unwrap();
        }
        std::fs::remove_file(&real).unwrap();

        // Only the two accepted files exist, both directly inside `dir`.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
