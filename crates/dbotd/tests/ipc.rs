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
            oneshot_cmd: None,
        }],
        ..Config::default()
    }
}

fn start(dir: &Path) -> Paths {
    start_with(dir, config())
}

fn start_with(dir: &Path, cfg: Config) -> Paths {
    let paths = Paths::under(dir);
    let p = paths.clone();
    std::thread::spawn(move || dbotd::actor::run_blocking(cfg, p));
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

    /// Polls the snapshot until mission 0 is in `phase`.
    fn wait(&mut self, phase: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let s = self.call(r#"{"op":"snapshot"}"#);
            if s["missions"][0]["phase"] == phase {
                return s;
            }
            assert!(Instant::now() < deadline, "never reached {phase}: {s}");
            std::thread::sleep(Duration::from_millis(50));
        }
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
    // Typing into a session that asked nothing needs --force.
    let r = c.call(r#"{"op":"answer","task":0,"text":"y"}"#);
    assert!(
        r["error"].as_str().unwrap().contains("no pending question"),
        "{r}"
    );
    let r = c.call(r#"{"op":"create","title":"x","cwd":"/tmp","isolate":true}"#);
    assert!(r["error"].as_str().unwrap().contains("isolate"), "{r}");
    assert_eq!(
        c.call(r#"{"op":"snapshot"}"#)["missions"][0]["id"].as_u64(),
        Some(id)
    );
}

#[test]
fn bad_cwd_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let p = start(dir.path());
    let mut c = Client::new(&p);
    let file = dir.path().join("f.txt");
    std::fs::write(&file, "").unwrap();
    for cwd in ["rel/dir", "/nonexistent/dbot", file.to_str().unwrap()] {
        let req = serde_json::json!({"op": "create", "title": "t", "cwd": cwd});
        let r = c.call(&req.to_string());
        assert_eq!(r["ok"], false, "{cwd}: {r}");
    }
    assert_eq!(c.call(r#"{"op":"create","title":"t"}"#)["ok"], false);
    assert!(
        c.call(r#"{"op":"snapshot"}"#)["missions"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    // A directory that disappears later blocks the next task instead of running it in $HOME.
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let req = serde_json::json!({"op": "create", "title": "t", "cwd": work});
    assert_eq!(c.call(&req.to_string())["ok"], true);
    c.wait("plan_review");
    std::fs::remove_dir(&work).unwrap();
    assert_eq!(c.call(r#"{"op":"approve","mission":0}"#)["ok"], true);
    let s = c.wait("blocked");
    let last = s["missions"][0]["tasks"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    let summary = last["result"]["summary"].as_str().unwrap();
    assert!(summary.contains("not a directory"), "{last}");

    // Fixed: retry runs the blocked task again and the mission finishes.
    std::fs::create_dir(&work).unwrap();
    let t = last["id"].as_u64().unwrap();
    let r = c.call(&format!(r#"{{"op":"retry","task":{t}}}"#));
    assert_eq!(r["ok"], true, "{r}");
    let s = c.wait("done");
    assert_eq!(s["missions"][0]["tasks"][t as usize]["status"], "retried");
    // A done task or mission cannot be retried or cancelled.
    assert_eq!(c.call(r#"{"op":"retry","task":0}"#)["ok"], false);
    let r = c.call(r#"{"op":"cancel","mission":0}"#);
    assert!(r["error"].as_str().unwrap().contains("already done"), "{r}");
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

#[test]
fn reject_reason_reaches_the_next_planner() {
    let dir = tempfile::tempdir().unwrap();
    let p = start(dir.path());
    let mut c = Client::new(&p);
    assert_eq!(
        c.call(r#"{"op":"create","title":"t","cwd":"/tmp"}"#)["ok"],
        true
    );
    c.wait("plan_review");
    let r = c.call(r#"{"op":"reject","mission":0,"reason":"split by module"}"#);
    assert_eq!(r["ok"], true, "{r}");
    let s = c.wait("plan_review");
    assert_eq!(s["missions"][0]["tasks"].as_array().unwrap().len(), 2);
    let prompt = std::fs::read_to_string(
        p.task_dir(dbot_core::MissionId(0), dbot_core::TaskId(1))
            .join("prompt.md"),
    )
    .unwrap();
    assert!(prompt.contains("## Rejected plan"), "{prompt}");
    assert!(prompt.contains("0: a ["), "{prompt}");
    assert!(prompt.contains("split by module"), "{prompt}");
    // Only a plan under review can be rejected.
    assert_eq!(c.call(r#"{"op":"approve","mission":0}"#)["ok"], true);
    assert_eq!(c.call(r#"{"op":"reject","mission":0}"#)["ok"], false);
}

/// Writes an unparseable result, waits for the engine's note, then writes a valid one.
const SLOPPY: &str = r#"printf nope > "$DBOT_TASK_DIR/result.json"; read note; echo "note: $note"; printf '%s' '{"status":"done","summary":"plan","slices":[{"name":"a"}]}' > "$DBOT_TASK_DIR/result.json.tmp" && mv "$DBOT_TASK_DIR/result.json.tmp" "$DBOT_TASK_DIR/result.json"; sleep 5"#;

#[test]
fn bad_result_is_rewritten() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config();
    cfg.agents[0].cmd = vec!["sh".into(), "-c".into(), SLOPPY.into(), "agent".into()];
    let p = start_with(dir.path(), cfg);
    let mut c = Client::new(&p);
    assert_eq!(
        c.call(r#"{"op":"create","title":"t","cwd":"/tmp"}"#)["ok"],
        true
    );
    let s = c.wait("plan_review");
    assert_eq!(s["missions"][0]["tasks"][0]["status"], "done", "{s}");
    let tdir = p.task_dir(dbot_core::MissionId(0), dbot_core::TaskId(0));
    assert_eq!(
        std::fs::read_to_string(tdir.join("result.bad.json")).unwrap(),
        "nope"
    );
}
