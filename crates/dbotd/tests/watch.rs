use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use dbot_core::{MissionId, ResultStatus, TaskId};
use dbotd::watch::{WatchMsg, spawn_watcher};
use tokio::sync::mpsc;
use tokio::time::timeout;

const M: MissionId = MissionId(2);
const T: TaskId = TaskId::new(M, 5);

struct Fixture {
    _dir: tempfile::TempDir,
    task_dir: PathBuf,
    rx: mpsc::Receiver<WatchMsg>,
    _w: notify::RecommendedWatcher,
}

fn setup() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let (tx, rx) = mpsc::channel(16);
    let w = spawn_watcher(root.clone(), tx).unwrap();
    // Created after the watch starts, like the daemon does for new tasks.
    let task_dir = root.join(format!("missions/{}/tasks/{}", M.0, T.0));
    fs::create_dir_all(&task_dir).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    Fixture {
        _dir: dir,
        task_dir,
        rx,
        _w: w,
    }
}

async fn recv(rx: &mut mpsc::Receiver<WatchMsg>, ms: u64) -> Option<WatchMsg> {
    timeout(Duration::from_millis(ms), rx.recv())
        .await
        .ok()
        .flatten()
}

fn write_atomic(dir: &std::path::Path, name: &str, body: &str) {
    let tmp = dir.join(format!("{name}.tmp"));
    fs::write(&tmp, body).unwrap();
    fs::rename(&tmp, dir.join(name)).unwrap();
}

#[tokio::test]
async fn tmp_then_rename_emits_once() {
    let mut f = setup();
    write_atomic(
        &f.task_dir,
        "result.json",
        r#"{"status":"done","summary":"s","verification":"v"}"#,
    );
    match recv(&mut f.rx, 2000).await {
        Some(WatchMsg::Result(m, t, r)) => {
            assert_eq!((m, t, r.status), (M, T, ResultStatus::Done));
            assert_eq!(&*r.summary, "s");
        }
        other => panic!("expected result, got {other:?}"),
    }
    assert!(recv(&mut f.rx, 200).await.is_none());
}

#[tokio::test]
async fn tmp_alone_emits_nothing() {
    let mut f = setup();
    fs::write(f.task_dir.join("result.json.tmp"), r#"{"status":"done"}"#).unwrap();
    assert!(recv(&mut f.rx, 200).await.is_none());
}

#[tokio::test]
async fn bad_json_is_bad_result() {
    let mut f = setup();
    write_atomic(&f.task_dir, "result.json", r#"{"status":"maybe""#);
    match recv(&mut f.rx, 2000).await {
        Some(WatchMsg::BadResult(m, t, _)) => assert_eq!((m, t), (M, T)),
        other => panic!("expected bad result, got {other:?}"),
    }
}

#[tokio::test]
async fn ask_json_emits_ask() {
    let mut f = setup();
    write_atomic(&f.task_dir, "ask.json", r#"{"question":"which db?"}"#);
    match recv(&mut f.rx, 2000).await {
        Some(WatchMsg::Ask(m, t, q)) => assert_eq!((m, t, &*q), (M, T, "which db?")),
        other => panic!("expected ask, got {other:?}"),
    }
}
