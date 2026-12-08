use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use dbotd::config::{Agent, BackendChoice, Config};
use dbotd::paths::Paths;
use serde_json::Value;

/// Agent that prints a line, then writes a one-slice planner result via tmp + rename.
const PLANNER: &str = r#"echo planning; sleep 0.3; printf '%s' '{"status":"done","summary":"plan","slices":[{"name":"a"}]}' > "$DBOT_TASK_DIR/result.json.tmp" && mv "$DBOT_TASK_DIR/result.json.tmp" "$DBOT_TASK_DIR/result.json""#;

fn config() -> Config {
    Config {
        backend: BackendChoice::Pty,
        impl_agent: "planner".into(),
        review_agent: "planner".into(),
        agents: vec![Agent {
            name: "planner".into(),
            cmd: vec!["sh".into(), "-c".into(), PLANNER.into(), "agent".into()],
        }],
        ..Config::default()
    }
}

fn start(dir: &Path) -> Paths {
    let paths = Paths::under(dir);
    let p = paths.clone();
    std::thread::spawn(move || dbotd::actor::run_blocking(config(), p));
    let deadline = Instant::now() + Duration::from_secs(5);
    while UnixStream::connect(&paths.socket).is_err() {
        assert!(Instant::now() < deadline, "daemon did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    paths
}

struct Client(BufReader<UnixStream>);

impl Client {
    fn new(p: &Paths) -> Self {
        let s = UnixStream::connect(&p.socket).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        Client(BufReader::new(s))
    }

    fn line(&mut self) -> Value {
        let mut l = String::new();
        self.0.read_line(&mut l).unwrap();
        serde_json::from_str(&l).unwrap_or_else(|e| panic!("{e}: {l:?}"))
    }

    fn call(&mut self, req: &str) -> Value {
        self.0.get_mut().write_all(req.as_bytes()).unwrap();
        self.0.get_mut().write_all(b"\n").unwrap();
        self.line()
    }
}

#[test]
fn create_then_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let p = start(dir.path());
    let mut c = Client::new(&p);
    let r = c.call(r#"{"op":"create","title":"hello","cwd":"/tmp","isolate":false}"#);
    assert_eq!(r["ok"], true, "{r}");
    let id = r["mission"].as_u64().unwrap();
    let s = c.call(r#"{"op":"snapshot"}"#);
    let m = &s["missions"][0];
    assert_eq!(m["id"].as_u64(), Some(id));
    assert_eq!(m["title"], "hello");
    assert_eq!(m["tasks"][0]["role"], "planner");
    // Unknown op / bad mission are errors, not crashes.
    assert_eq!(c.call(r#"{"op":"nope"}"#)["ok"], false);
    assert_eq!(c.call(r#"{"op":"approve","mission":42}"#)["ok"], false);
    assert_eq!(
        c.call(r#"{"op":"snapshot"}"#)["missions"][0]["id"].as_u64(),
        Some(id)
    );
}

#[test]
fn subscribe_gets_phase_events() {
    let dir = tempfile::tempdir().unwrap();
    let p = start(dir.path());
    let mut sub = Client::new(&p);
    let snap = sub.call(r#"{"op":"subscribe"}"#);
    assert!(snap["missions"].as_array().unwrap().is_empty());
    let mut c = Client::new(&p);
    assert_eq!(
        c.call(r#"{"op":"create","title":"t","cwd":"/tmp"}"#)["ok"],
        true
    );
    let (mut seen, mut activity) = (Vec::new(), Vec::new());
    loop {
        let ev = sub.line();
        if let Some(s) = ev["activity"].as_u64() {
            activity.push(s);
            continue;
        }
        let t = ev["event"]["t"].as_str().unwrap().to_string();
        let phase = ev["event"]["phase"].as_str().map(str::to_string);
        seen.push(t.clone());
        if phase.as_deref() == Some("plan_review") {
            // The normalized plan rides along with phase changes.
            assert_eq!(ev["slices"][0]["name"], "a", "{ev}");
            assert_eq!(ev["ui_change"], false);
            break;
        }
    }
    assert_eq!(activity, [0], "planner session output is announced once");
    assert_eq!(
        seen,
        [
            "MissionCreated",
            "PhaseEntered",
            "TaskQueued",
            "TaskStarted",
            "TaskFinished",
            "PhaseEntered"
        ]
    );
    // Approve moves on to Recon.
    assert_eq!(c.call(r#"{"op":"approve","mission":0}"#)["ok"], true);
    let s = c.call(r#"{"op":"snapshot"}"#);
    assert_ne!(s["missions"][0]["phase"], "plan_review");
}

#[test]
fn second_daemon_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let p = start(dir.path());
    let err = dbotd::actor::run_blocking(config(), p.clone()).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
    // The first one still answers.
    assert!(Client::new(&p).call(r#"{"op":"snapshot"}"#)["missions"].is_array());
}
