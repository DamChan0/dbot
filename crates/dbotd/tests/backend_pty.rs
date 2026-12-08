use std::path::Path;
use std::time::Duration;

use dbot_core::{BackendKind, SessionId};
use dbotd::backend::{Backend, BackendMsg, PtyBackend, SpawnSpec};
use tokio::sync::mpsc;
use tokio::time::timeout;

fn spec<'a>(cmd: &'a [Box<str>]) -> SpawnSpec<'a> {
    SpawnSpec {
        cmd,
        cwd: Path::new("/tmp"),
        prompt: "the prompt",
        prompt_file: Path::new("/nonexistent"),
        title: "t",
        env: &[],
    }
}

/// Collects output of `s` until it exits.
async fn run_to_exit(
    b: &mut Backend,
    rx: &mut mpsc::Receiver<BackendMsg>,
    s: SessionId,
) -> (Vec<u8>, Option<i32>) {
    let mut out = Vec::new();
    loop {
        match timeout(Duration::from_secs(5), rx.recv()).await.unwrap() {
            Some(BackendMsg::Output(id, bytes)) => {
                assert_eq!(id, s);
                b.output(id, &bytes);
                out.extend_from_slice(&bytes);
            }
            Some(BackendMsg::Exited(id, code)) => {
                assert_eq!(id, s);
                return (out, code);
            }
            None => panic!("channel closed"),
        }
    }
}

#[tokio::test]
async fn pty_spawn_echo_and_exit() {
    let mut b = Backend::Pty(PtyBackend::new(1024));
    assert_eq!(b.kind(), BackendKind::Pty);
    let (tx, mut rx) = mpsc::channel(64);
    let cmd: Vec<Box<str>> = vec!["sh".into(), "-c".into(), "echo hi $DBOT_X".into()];
    let env = [("DBOT_X", "there".to_string())];
    let s = SessionId(3);
    b.spawn(
        s,
        &SpawnSpec {
            env: &env,
            ..spec(&cmd)
        },
        tx,
    )
    .await
    .unwrap();
    let (out, code) = run_to_exit(&mut b, &mut rx, s).await;
    assert!(String::from_utf8_lossy(&out).contains("hi there"));
    assert_eq!(code, Some(0));
    let mut tail = Vec::new();
    b.tail(s, &mut tail);
    assert!(String::from_utf8_lossy(&tail).contains("hi there"));
}

#[tokio::test]
async fn pty_send_reaches_live_session_and_fails_after_exit() {
    let mut b = Backend::Pty(PtyBackend::new(1024));
    let (tx, mut rx) = mpsc::channel(64);
    let cmd: Vec<Box<str>> = vec!["sh".into(), "-c".into(), "read x; echo got:$x".into()];
    let s = SessionId(0);
    b.spawn(s, &spec(&cmd), tx).await.unwrap();
    b.send(s, "abc").await.unwrap();
    let (out, code) = run_to_exit(&mut b, &mut rx, s).await;
    assert!(String::from_utf8_lossy(&out).contains("got:abc"));
    assert_eq!(code, Some(0));
    b.exited(s);
    assert!(b.send(s, "again").await.is_err());
    assert!(b.send(SessionId(99), "nobody").await.is_err());
}
