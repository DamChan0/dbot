//! Dbot GUI shell: relays the dbotd `subscribe` stream to the webview and forwards the
//! few user actions (approve/reject/answer/cancel/open) plus `tail`. No polling: the stream
//! pushes every change, and a dropped daemon is re-joined when its socket reappears.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, Once, mpsc};
use std::time::Duration;

use dbot_core::{MissionId, TaskId};
use dbotd::paths::Paths;
use notify::{RecursiveMode, Watcher};
use serde_json::Value;
use tauri::{AppHandle, Emitter, State};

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
    let op = req["op"].as_str().unwrap_or_default().to_string();
    if !matches!(
        op.as_str(),
        "approve" | "reject" | "answer" | "cancel" | "retry" | "tail" | "open" | "ws_create" | "ws_update" | "ws_delete" | "chat" | "chat_stop" | "chat_history" | "usage"
    ) {
        return Err(format!("operation {op:?} is not available in the GUI"));
    }
    let sock = paths.socket.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut s = UnixStream::connect(&sock).map_err(|e| format!("dbotd: {e}"))?;
        // `usage` runs `omp usage -j` (up to 30 s in the engine).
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
    })
    .await
    .map_err(|e| e.to_string())?
}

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
    let local = std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/bin/dbot"));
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
async fn engine_ensure(paths: State<'_, Paths>, eng: State<'_, Engine>, fake: bool) -> Result<(), String> {
    if UnixStream::connect(&paths.socket).is_ok() {
        return Ok(());
    }
    spawn_engine(&eng, &paths, fake)
}

/// Restarts the engine this app started (fake-mode toggle).
#[tauri::command]
async fn engine_restart(paths: State<'_, Paths>, eng: State<'_, Engine>, fake: bool) -> Result<(), String> {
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
        .manage(Paths::from_env())
        .manage(Engine::default())
        .invoke_handler(tauri::generate_handler![start, request, prompt, engine_ensure, engine_restart])
        .run(tauri::generate_context!())
        .expect("error while running Dbot GUI");
}
