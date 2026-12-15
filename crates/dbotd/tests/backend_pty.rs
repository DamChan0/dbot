use std::path::Path;
use std::time::{Duration, Instant};

use dbot_core::{BackendKind, SessionId};
use dbotd::backend::{Backend, BackendMsg, PtyBackend, SpawnSpec};
use tokio::sync::mpsc;
use tokio::time::timeout;

fn spec<'a>(cmd: &'a [Box<str>]) -> SpawnSpec<'a> {
    SpawnSpec {
        cmd,
        cwd: Path::new("/tmp"),
        prompt: "the prompt",
        title: "t",
        env: &[],
    }
}

/// Collects output of `s` until it exits.
async fn run_to_exit(
    b: &mut Backend,
    rx: &mut mpsc::Receiver<BackendMsg>,
    s: SessionId,
) -> (Vec<u8>, Box<str>) {
    let mut out = Vec::new();
    loop {
        match timeout(Duration::from_secs(10), rx.recv()).await.unwrap() {
            Some(BackendMsg::Output(id, bytes)) => {
                assert_eq!(id, s);
                b.output(id, &bytes);
                out.extend_from_slice(&bytes);
            }
            Some(BackendMsg::Exited(id, how)) => {
                assert_eq!(id, s);
                return (out, how);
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
    let (out, how) = run_to_exit(&mut b, &mut rx, s).await;
    assert!(String::from_utf8_lossy(&out).contains("hi there"));
    assert_eq!(&*how, "exited with code 0");
    let mut tail = Vec::new();
    b.tail(s, &mut tail).await.unwrap();
    assert!(String::from_utf8_lossy(&tail).contains("hi there"));
    assert!(b.tail(SessionId(99), &mut tail).await.is_err());
}

#[tokio::test]
async fn pty_send_reaches_live_session_and_fails_after_exit() {
    let mut b = Backend::Pty(PtyBackend::new(1024));
    let (tx, mut rx) = mpsc::channel(64);
    let cmd: Vec<Box<str>> = vec!["sh".into(), "-c".into(), "read x; echo got:$x".into()];
    let s = SessionId(0);
    b.spawn(s, &spec(&cmd), tx).await.unwrap();
    b.send(s, "abc").await.unwrap();
    let (out, how) = run_to_exit(&mut b, &mut rx, s).await;
    assert!(String::from_utf8_lossy(&out).contains("got:abc"));
    assert_eq!(&*how, "exited with code 0");
    b.exited(s);
    assert!(b.send(s, "again").await.is_err());
    assert!(b.send(SessionId(99), "nobody").await.is_err());
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the pid exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Stop reaches the worker's children too, even ones that ignore SIGHUP and SIGTERM.
#[tokio::test]
async fn pty_stop_kills_the_process_group() {
    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("pid");
    let mut b = Backend::Pty(PtyBackend::new(1024));
    let (tx, mut rx) = mpsc::channel(64);
    let script = format!(
        "trap '' HUP TERM; sleep 60 & echo $! > {}; wait",
        pidfile.display()
    );
    let cmd: Vec<Box<str>> = vec!["sh".into(), "-c".into(), script.into()];
    let s = SessionId(0);
    b.spawn(s, &spec(&cmd), tx).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let child: i32 = loop {
        if let Some(p) = std::fs::read_to_string(&pidfile)
            .ok()
            .and_then(|p| p.trim().parse().ok())
        {
            break p;
        }
        assert!(Instant::now() < deadline, "worker did not start");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(alive(child));
    b.stop(s).await.unwrap();
    let (_, how) = run_to_exit(&mut b, &mut rx, s).await;
    assert!(how.contains("signal"), "{how}");
    // `sleep` is a zombie of the gone shell at worst; reaped by init soon after.
    let deadline = Instant::now() + Duration::from_secs(10);
    while alive(child) {
        assert!(Instant::now() < deadline, "child {child} survived stop");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The ring survives for `tail`.
    assert!(b.tail(s, &mut Vec::new()).await.is_ok());
}
