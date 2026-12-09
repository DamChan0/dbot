//! Dbot GUI shell: relays the dbotd `subscribe` stream to the webview and forwards the
//! few user actions (approve/reject/answer/cancel/open) plus `tail`. No polling: the stream
//! pushes every change, and a dropped daemon is re-joined when its socket reappears.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Once, mpsc};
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
#[tauri::command]
fn request(paths: State<'_, Paths>, req: Value) -> Result<Value, String> {
    let op = req["op"].as_str().unwrap_or_default();
    if !matches!(op, "approve" | "reject" | "answer" | "cancel" | "tail" | "open") {
        return Err(format!("operation {op:?} is not available in the GUI"));
    }
    let mut s = UnixStream::connect(&paths.socket).map_err(|e| format!("dbotd: {e}"))?;
    s.set_read_timeout(Some(Duration::from_secs(10)))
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

fn main() {
    tauri::Builder::default()
        .manage(Paths::from_env())
        .invoke_handler(tauri::generate_handler![start, request, prompt])
        .run(tauri::generate_context!())
        .expect("error while running Dbot GUI");
}
