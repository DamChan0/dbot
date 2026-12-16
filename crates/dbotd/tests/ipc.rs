mod common;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use dbotd::config::{Agent, BackendChoice, Config};
use dbotd::paths::Paths;
use serde_json::{Value, json};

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
    let mut todo_update = None;
    loop {
        let ev = sub.line();
        if let Some(s) = ev["activity"].as_u64() {
            activity.push(s);
            continue;
        }
        let t = ev["event"]["t"].as_str().unwrap().to_string();
        if t == "TodosChanged" {
            todo_update = Some(ev["event"]["todos"].clone());
            continue;
        }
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
    let todos = todo_update.expect("the subscriber should receive the planner's checklist");
    assert_eq!(todos[0]["done"], true);
    assert_eq!(todos[1]["done"], false);
    assert_eq!(
        todos,
        c.call(r#"{"op":"snapshot"}"#)["missions"][0]["todos"]
    );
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

// ---- workspaces, lead chat, usage ----

fn with_lead(script: &str) -> Config {
    // argv: sh -c <script> lead <message>, so the message is $1.
    Config {
        lead_cmd: Some(vec!["sh".into(), "-c".into(), script.into(), "lead".into()]),
        ..config()
    }
}

fn create_ws(c: &mut Client, extra: Value) -> Value {
    let mut req = json!({"op": "ws_create", "name": "demo", "cwd": "/tmp"});
    req.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    c.call(&req.to_string())
}

fn chat(c: &mut Client, ws: &str, text: &str) -> Value {
    c.call(&json!({"op": "chat", "workspace": ws, "text": text}).to_string())
}

fn history(c: &mut Client, ws: &str) -> Vec<Value> {
    let r = c.call(&json!({"op": "chat_history", "workspace": ws}).to_string());
    r["messages"]
        .as_array()
        .unwrap_or_else(|| panic!("{r}"))
        .clone()
}

/// Polls the chat history until `done` holds.
fn wait_history(c: &mut Client, ws: &str, done: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let h = history(c, ws);
        if done(&h) {
            return h;
        }
        assert!(Instant::now() < deadline, "history never matched: {h:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn texts(h: &[Value], role: &str) -> Vec<String> {
    h.iter()
        .filter(|m| m["role"] == role)
        .map(|m| m["text"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn workspace_roundtrip_and_events() {
    let dir = tempfile::tempdir().unwrap();
    let p = start(dir.path());
    let mut sub = Client::new(&p);
    assert!(sub.call(r#"{"op":"subscribe"}"#)["workspaces"].is_array());
    let mut c = Client::new(&p);
    let r = create_ws(
        &mut c,
        json!({"notes": "use tabs", "context_files": ["/tmp/NOTES.md"], "lead_agent": "claude"}),
    );
    assert_eq!(r["ok"], true, "{r}");
    let w = &r["workspace"];
    assert_eq!(
        (w["id"].as_str(), w["cwd"].as_str()),
        (Some("w0"), Some("/tmp"))
    );
    assert_eq!(w["lead_agent"], "claude");
    assert_eq!(
        (w["busy"].clone(), w["queued"].clone()),
        (json!(false), json!(0))
    );
    assert_eq!(sub.line()["t"], "WorkspaceChanged");

    let r = c.call(r#"{"op":"ws_update","id":"w0","name":"renamed","notes":"n2"}"#);
    assert_eq!(r["workspace"]["name"], "renamed", "{r}");
    assert_eq!(r["workspace"]["lead_agent"], "claude");
    assert_eq!(
        (&r["workspace"]["model"], &r["workspace"]["effort"]),
        (&json!(""), &json!("auto"))
    );
    assert_eq!(sub.line()["workspace"]["notes"], "n2");
    let r = c.call(r#"{"op":"ws_update","id":"w0","model":" opus ","effort":"high"}"#);
    assert_eq!(r["workspace"]["model"], "opus", "{r}");
    assert_eq!(sub.line()["workspace"]["effort"], "high");
    for bad in [
        r#"{"op":"ws_update","id":"w0","model":"-x"}"#,
        r#"{"op":"ws_update","id":"w0","model":"a b"}"#,
        r#"{"op":"ws_update","id":"w0","effort":"extreme"}"#,
        r#"{"op":"ws_create","name":"x","cwd":"/tmp","model":"--help"}"#,
    ] {
        assert_eq!(c.call(bad)["ok"], false, "{bad}");
    }
    let saved = std::fs::read(p.ws_dir(dbot_core::WsId(0)).join("workspace.json")).unwrap();
    let saved: Value = serde_json::from_slice(&saved).unwrap();
    assert_eq!(
        (&saved["model"], &saved["effort"]),
        (&json!("opus"), &json!("high"))
    );
    let s = c.call(r#"{"op":"snapshot"}"#);
    assert_eq!(s["workspaces"][0]["model"], "opus");
    assert_eq!(
        s["workspaces"][0]["context_files"],
        json!(["/tmp/NOTES.md"])
    );

    for bad in [
        r#"{"op":"ws_create","name":" ","cwd":"/tmp"}"#,
        r#"{"op":"ws_create","name":"x","cwd":"relative"}"#,
        r#"{"op":"ws_update","id":"w9"}"#,
        r#"{"op":"ws_delete","id":"nope"}"#,
        r#"{"op":"chat","workspace":"w9","text":"hi"}"#,
        r#"{"op":"chat","workspace":"w0","text":"  "}"#,
    ] {
        assert_eq!(c.call(bad)["ok"], false, "{bad}");
    }
    let r = c.call(r#"{"op":"ws_delete","id":"w0"}"#);
    assert_eq!(r["ok"], true, "{r}");
    assert!(r["note"].as_str().unwrap().contains("untouched"), "{r}");
    assert_eq!(sub.line(), json!({"t": "WorkspaceDeleted", "id": "w0"}));
    assert!(
        c.call(r#"{"op":"snapshot"}"#)["workspaces"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    // A deleted workspace's id is not handed out again while the daemon runs.
    assert_eq!(create_ws(&mut c, json!({}))["workspace"]["id"], "w1");
}

#[test]
fn workspaces_and_chat_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("config/dbot")).unwrap();
    std::fs::create_dir_all(root.join("run")).unwrap();
    std::fs::write(
        root.join("config/dbot/config.toml"),
        "lead_cmd = [\"sh\", \"-c\", \"echo reply:$1\", \"lead\"]\n",
    )
    .unwrap();
    let (d, p) = common::Daemon::start(root, &mut common::daemon_command(root));
    let mut c = Client::new(&p);
    create_ws(&mut c, json!({"notes": "keep me"}));
    create_ws(&mut c, json!({"name": "second"}));
    let png = root.join("picture.png");
    std::fs::write(&png, b"image test").unwrap();
    let req = json!({"op":"chat", "workspace":"w1", "text":"hello", "files":[png]});
    assert_eq!(c.call(&req.to_string())["queued"], 0);
    std::fs::remove_file(png).unwrap();
    wait_history(&mut c, "w1", |h| texts(h, "lead") == ["reply:hello"]);
    drop(d);

    let (_d, p) = common::Daemon::start(root, &mut common::daemon_command(root));
    let mut c = Client::new(&p);
    let s = c.call(r#"{"op":"snapshot"}"#);
    let names: Vec<_> = s["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["name"].clone())
        .collect();
    assert_eq!(names, [json!("demo"), json!("second")]);
    assert_eq!(s["workspaces"][0]["notes"], "keep me");
    let h = history(&mut c, "w1");
    let attached = p.ws_dir(dbot_core::WsId(1)).join("files/0001-picture.png");
    let user = h.iter().find(|m| m["role"] == "user").unwrap();
    assert_eq!(user["files"], json!([attached]));
    assert_eq!(std::fs::read(attached).unwrap(), b"image test");
    assert_eq!(
        (texts(&h, "user"), texts(&h, "lead")),
        (vec!["hello".to_owned()], vec!["reply:hello".to_owned()])
    );
    assert_eq!(create_ws(&mut c, json!({}))["workspace"]["id"], "w2");
}

#[test]
fn chat_goes_busy_queued_then_drains_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let p = start_with(dir.path(), with_lead(r#"sleep 0.2; echo "reply: $1""#));
    let mut c = Client::new(&p);
    create_ws(&mut c, json!({}));
    let mut sub = Client::new(&p);
    sub.call(r#"{"op":"subscribe"}"#);

    // One turn running, then up to 8 waiting; the next one is refused.
    for (i, t) in ["a", "b", "c", "d", "e", "f", "g", "h", "i"]
        .iter()
        .enumerate()
    {
        let r = chat(&mut c, "w0", t);
        assert_eq!(r, json!({"ok": true, "queued": i}), "{t}");
    }
    let r = chat(&mut c, "w0", "j");
    assert_eq!(r["ok"], false, "{r}");
    assert!(r["error"].as_str().unwrap().contains("busy"), "{r}");
    let s = c.call(r#"{"op":"snapshot"}"#);
    assert_eq!(
        (
            s["workspaces"][0]["busy"].clone(),
            s["workspaces"][0]["queued"].clone()
        ),
        (json!(true), json!(8))
    );

    let h = wait_history(&mut c, "w0", |h| texts(h, "lead").len() == 9);
    let order: Vec<String> = "abcdefghi".chars().map(String::from).collect();
    assert_eq!(texts(&h, "user"), order);
    let want: Vec<String> = order.iter().map(|t| format!("reply: {t}")).collect();
    assert_eq!(texts(&h, "lead"), want);
    assert!(!texts(&h, "user").contains(&"j".to_owned()));

    // The subscriber saw the queue shrink and finally the idle state.
    let mut queued = Vec::new();
    loop {
        let ev = sub.line();
        if ev["t"] == "LeadBusy" {
            queued.push((
                ev["busy"].as_bool().unwrap(),
                ev["queued"].as_u64().unwrap(),
            ));
            if ev["busy"] == false {
                break;
            }
        }
    }
    assert_eq!(queued.last(), Some(&(false, 0)));
    assert!(
        queued.contains(&(true, 8)) && queued.contains(&(true, 0)),
        "{queued:?}"
    );
    let s = c.call(r#"{"op":"snapshot"}"#);
    assert_eq!(s["workspaces"][0]["busy"], false);
}

#[test]
fn stop_kills_the_turn_and_the_queue_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let p = start_with(
        dir.path(),
        with_lead(r#"[ "$1" = slow ] && sleep 30; echo "reply: $1""#),
    );
    let mut c = Client::new(&p);
    create_ws(&mut c, json!({}));
    chat(&mut c, "w0", "slow");
    assert_eq!(chat(&mut c, "w0", "next")["queued"], 1);
    assert_eq!(c.call(r#"{"op":"chat_stop","workspace":"w0"}"#)["ok"], true);
    let h = wait_history(&mut c, "w0", |h| texts(h, "lead") == ["reply: next"]);
    assert_eq!(texts(&h, "system"), ["중단됨"]);
}

#[test]
fn timeout_kills_the_process_group() {
    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("child.pid");
    let script = format!("sleep 60 & echo $! > {}; wait", pidfile.display());
    let mut cfg = with_lead(&script);
    cfg.lead_timeout_secs = 1;
    let p = start_with(dir.path(), cfg);
    let mut c = Client::new(&p);
    create_ws(&mut c, json!({}));
    chat(&mut c, "w0", "hang");
    let h = wait_history(&mut c, "w0", |h| !texts(h, "system").is_empty());
    assert!(texts(&h, "system")[0].contains("시간 초과"), "{h:?}");
    // The background child of the lead's shell is gone too (or a reaped-later zombie).
    let pid = std::fs::read_to_string(&pidfile).unwrap().trim().to_owned();
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    assert!(
        stat.is_empty() || stat.contains(") Z"),
        "child {pid} survived: {stat}"
    );
    assert_eq!(
        c.call(r#"{"op":"snapshot"}"#)["workspaces"][0]["busy"],
        false
    );
}

#[test]
fn lead_stdout_is_capped() {
    let dir = tempfile::tempdir().unwrap();
    let p = start_with(
        dir.path(),
        with_lead("head -c 600000 /dev/zero | tr '\\0' x"),
    );
    let mut c = Client::new(&p);
    create_ws(&mut c, json!({}));
    chat(&mut c, "w0", "big");
    let h = wait_history(&mut c, "w0", |h| !texts(h, "lead").is_empty());
    let len = texts(&h, "lead")[0].len();
    assert!((256 * 1024..256 * 1024 + 200).contains(&len), "{len}");
}

#[test]
fn failing_lead_is_reported_in_the_chat() {
    let dir = tempfile::tempdir().unwrap();
    let p = start_with(dir.path(), with_lead("echo broken >&2; exit 3"));
    let mut c = Client::new(&p);
    create_ws(&mut c, json!({}));
    chat(&mut c, "w0", "hi");
    let h = wait_history(&mut c, "w0", |h| !texts(h, "system").is_empty());
    let sys = &texts(&h, "system")[0];
    assert!(sys.contains("lead 실패") && sys.contains("broken"), "{sys}");
}

#[test]
fn workspace_mission_gets_context_and_blocks_deletion_while_running() {
    let dir = tempfile::tempdir().unwrap();
    let p = start(dir.path());
    let mut c = Client::new(&p);
    create_ws(
        &mut c,
        json!({"notes": "use tabs", "context_files": ["/tmp/DESIGN.md"]}),
    );
    // No cwd: the workspace's folder is used.
    let r = c.call(r#"{"op":"create","title":"do it","workspace":"w0"}"#);
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(c.call(r#"{"op":"create","title":"x"}"#)["ok"], false);
    assert_eq!(
        c.call(r#"{"op":"create","title":"x","workspace":"w5"}"#)["ok"],
        false
    );
    let s = c.wait("plan_review");
    assert_eq!(
        (
            s["missions"][0]["workspace"].as_str(),
            s["missions"][0]["cwd"].as_str()
        ),
        (Some("w0"), Some("/tmp"))
    );

    let prompt = std::fs::read_to_string(
        p.task_dir(dbot_core::MissionId(0), dbot_core::TaskId(0))
            .join("prompt.md"),
    )
    .unwrap();
    assert!(
        prompt.contains("use tabs") && prompt.contains("- /tmp/DESIGN.md"),
        "{prompt}"
    );

    let r = c.call(r#"{"op":"ws_delete","id":"w0"}"#);
    assert!(
        r["error"].as_str().unwrap().contains("running mission"),
        "{r}"
    );
    let h = history(&mut c, "w0");
    assert_eq!(texts(&h, "system"), ["mission m0: 계획 승인 대기"]);
    assert_eq!(h[0]["mission"], 0);

    c.call(r#"{"op":"cancel","mission":0}"#);
    assert_eq!(
        texts(&history(&mut c, "w0"), "system").last().unwrap(),
        "mission m0: 취소됨"
    );
    assert_eq!(c.call(r#"{"op":"ws_delete","id":"w0"}"#)["ok"], true);
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_owned()
}

#[test]
fn workspace_branch_makes_a_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ],
    );
    git(&repo, &["branch", "dev"]);
    let p = start(dir.path());
    let mut c = Client::new(&p);
    let at = |id: &str| format!("{}/worktrees/{id}", p.data.display());

    // New branch: `-b`.
    let r = create_ws(&mut c, json!({"cwd": repo, "branch": "feat/x"}));
    assert_eq!(r["ok"], true, "{r}");
    let w = &r["workspace"];
    assert_eq!(w["cwd"], at("w0-feat-x"));
    assert_eq!(
        (w["repo"].as_str(), w["branch"].as_str()),
        (repo.to_str(), Some("feat/x"))
    );
    assert_eq!(
        git(
            Path::new(w["cwd"].as_str().unwrap()),
            &["branch", "--show-current"]
        ),
        "feat/x"
    );
    // Existing branch: no `-b`.
    let r = create_ws(&mut c, json!({"cwd": repo, "branch": "dev"}));
    assert_eq!(r["workspace"]["cwd"], at("w1-dev"), "{r}");
    // git's own message comes back: the branch is checked out in w0 already.
    let r = create_ws(&mut c, json!({"cwd": repo, "branch": "feat/x"}));
    assert!(r["error"].as_str().unwrap().contains("feat/x"), "{r}");
    // Not a repository.
    let r = create_ws(&mut c, json!({"cwd": "/tmp", "branch": "b"}));
    assert!(
        r["error"]
            .as_str()
            .unwrap()
            .contains("not a git repository"),
        "{r}"
    );
    // Deleting keeps the worktree and says so.
    let r = c.call(r#"{"op":"ws_delete","id":"w0"}"#);
    assert!(
        r["note"].as_str().unwrap().contains("worktree is kept"),
        "{r}"
    );
    assert!(Path::new(&at("w0-feat-x")).join(".git").exists());
}

#[test]
fn usage_is_cached_and_shared_between_concurrent_requests() {
    let dir = tempfile::tempdir().unwrap();
    let counter = dir.path().join("runs");
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/omp-usage.json");
    let script = format!("echo x >> {}; sleep 0.3; cat {fixture}", counter.display());
    let cfg = Config {
        usage_cmd: vec!["sh".into(), "-c".into(), script.into()],
        ..config()
    };
    let p = start_with(dir.path(), cfg);
    let runs = || {
        std::fs::read_to_string(&counter)
            .unwrap_or_default()
            .lines()
            .count()
    };
    let (mut a, mut b) = (Client::new(&p), Client::new(&p));
    // Both requests are in flight before either is answered: one fetch.
    for c in [&mut a, &mut b] {
        c.0.get_mut().write_all(b"{\"op\":\"usage\"}\n").unwrap();
    }
    let (ra, rb) = (a.line(), b.line());
    assert_eq!(ra, rb);
    assert_eq!(ra["ok"], true, "{ra}");
    assert!(ra["fetched_at"].as_u64().unwrap() > 1_000_000_000_000);
    let item = ra["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "anthropic:7d")
        .unwrap();
    assert_eq!(
        (item["provider"].as_str(), item["label"].as_str()),
        (Some("anthropic"), Some("Claude 7 Day"))
    );
    assert!(item["used"].is_number() && item["resets_at"].is_number());
    assert_eq!(runs(), 1);
    // Served from the cache, then refreshed on request.
    assert_eq!(a.call(r#"{"op":"usage"}"#), ra);
    assert_eq!(runs(), 1);
    assert_eq!(a.call(r#"{"op":"usage","refresh":true}"#)["ok"], true);
    assert_eq!(runs(), 2);
}

#[test]
fn usage_failure_is_an_error_and_not_cached() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = Config {
        usage_cmd: vec!["sh".into(), "-c".into(), "echo boom >&2; exit 3".into()],
        ..config()
    };
    let p = start_with(dir.path(), cfg);
    let mut c = Client::new(&p);
    for _ in 0..2 {
        let r = c.call(r#"{"op":"usage"}"#);
        assert_eq!(r["ok"], false, "{r}");
        assert!(r["error"].as_str().unwrap().contains("boom"), "{r}");
    }
}

#[test]
fn models_are_listed_in_order_cached_and_shared() {
    let dir = tempfile::tempdir().unwrap();
    let counter = dir.path().join("runs");
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/omp-models.json"
    );
    let script = format!("echo x >> {}; sleep 0.3; cat {fixture}", counter.display());
    let cfg = Config {
        models_cmd: vec!["sh".into(), "-c".into(), script.into()],
        ..config()
    };
    let p = start_with(dir.path(), cfg);
    let runs = || {
        std::fs::read_to_string(&counter)
            .unwrap_or_default()
            .lines()
            .count()
    };
    let (mut a, mut b) = (Client::new(&p), Client::new(&p));
    // Both requests are in flight before either is answered: one fetch.
    for c in [&mut a, &mut b] {
        c.0.get_mut().write_all(b"{\"op\":\"models\"}\n").unwrap();
    }
    let (ra, rb) = (a.line(), b.line());
    assert_eq!(ra, rb);
    assert_eq!(ra["ok"], true, "{ra}");
    assert!(ra["fetched_at"].as_u64().unwrap() > 1_000_000_000_000);
    // Every model of the command's output, in its order, and nothing but the three keys.
    let raw: Value = serde_json::from_slice(&std::fs::read(fixture).unwrap()).unwrap();
    let want: Vec<Value> = raw["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| json!({"selector": m["selector"], "name": m["name"], "provider": m["provider"]}))
        .collect();
    assert!(want.len() >= 5);
    assert_eq!(ra["models"], json!(want));
    assert_eq!(runs(), 1);
    // Served from the cache, then refreshed on request.
    assert_eq!(a.call(r#"{"op":"models"}"#), ra);
    assert_eq!(runs(), 1);
    assert_eq!(a.call(r#"{"op":"models","refresh":true}"#)["ok"], true);
    assert_eq!(runs(), 2);
    // A listed selector is a valid workspace model and is stored as is.
    let sel = ra["models"][3]["selector"].as_str().unwrap();
    assert_eq!(sel.matches('/').count(), 2, "{sel}");
    let r = a.call(&json!({"op":"ws_create","name":"x","cwd":"/tmp","model":sel}).to_string());
    assert_eq!(r["ok"], true, "{r}");
    let r = a
        .call(&json!({"op":"ws_update","id":"w0","model":ra["models"][0]["selector"]}).to_string());
    assert_eq!(r["workspace"]["model"], ra["models"][0]["selector"], "{r}");
    let r = a.call(&json!({"op":"ws_update","id":"w0","model":sel}).to_string());
    assert_eq!(r["workspace"]["model"], sel, "{r}");
    assert_eq!(
        a.call(r#"{"op":"snapshot"}"#)["workspaces"][0]["model"],
        sel
    );
}

#[test]
fn models_failure_is_an_error_and_not_cached() {
    let dir = tempfile::tempdir().unwrap();
    let counter = dir.path().join("runs");
    let script = format!("echo x >> {}; echo boom >&2; exit 3", counter.display());
    let cfg = Config {
        models_cmd: vec!["sh".into(), "-c".into(), script.into()],
        ..config()
    };
    let p = start_with(dir.path(), cfg);
    let mut c = Client::new(&p);
    for _ in 0..2 {
        let r = c.call(r#"{"op":"models"}"#);
        assert_eq!(r["ok"], false, "{r}");
        assert!(r["error"].as_str().unwrap().contains("boom"), "{r}");
    }
    let runs = std::fs::read_to_string(&counter).unwrap();
    assert_eq!(runs.lines().count(), 2);
}

#[test]
fn dbotd_help_prints_usage_instead_of_starting() {
    let root = tempfile::tempdir().unwrap();
    let run = |arg: &str| {
        let mut c = common::daemon_command(root.path())
            .arg(arg)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while c.try_wait().unwrap().is_none() {
            if Instant::now() > deadline {
                c.kill().unwrap();
                c.wait().unwrap();
                panic!("dbotd {arg} kept running");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        c.wait_with_output().unwrap()
    };
    let o = run("--help");
    assert!(o.status.success() && String::from_utf8_lossy(&o.stdout).contains("usage: dbotd"));
    assert!(!String::from_utf8_lossy(&o.stdout).contains("--fake"));
    let o = run("--bogus");
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn concurrent_inbox_sends_publish_distinct_messages_and_notify_the_worker() {
    use dbot_core::{MissionId, TaskId};

    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config();
    let cmd =
        r#"while IFS= read -r line; do printf '%s\n' "$line" >> "$DBOT_TASK_DIR/notices"; done"#;
    cfg.agents[0].cmd = vec!["sh".into(), "-c".into(), cmd.into(), "agent".into()];
    let p = start_with(dir.path(), cfg);
    let mut a = Client::new(&p);
    let mut b = Client::new(&p);
    assert_eq!(
        a.call(r#"{"op":"create","title":"t","cwd":"/tmp"}"#)["ok"],
        true
    );
    let task_dir = p.task_dir(MissionId(0), TaskId(0));
    let inbox = task_dir.join("inbox");
    let png = dir.path().join("picture.png");
    let missing = dir.path().join("missing.png");
    std::fs::write(&png, b"test png").unwrap();
    let send = |text, files: Value| json!({"op":"send","task":0,"text":text,"files":files});
    for files in [
        json!(["relative.png"]),
        json!([dir.path()]),
        json!([png, missing]),
        json!(vec![&png; 17]),
    ] {
        let r = a.call(&send("bad", files).to_string());
        assert_eq!(r["ok"], false, "{r}");
    }
    assert!(std::fs::read_dir(&inbox).unwrap().next().is_none());
    for (client, text) in [(&mut a, "first"), (&mut b, "second")] {
        writeln!(client.0.get_mut(), "{}", send(text, json!([png]))).unwrap();
    }
    let mut mapped = [(a.line(), "first"), (b.line(), "second")];
    mapped.sort_by_key(|(r, _)| r["seq"].as_u64());
    let deadline = Instant::now() + Duration::from_secs(5);
    let notices = loop {
        let s = std::fs::read_to_string(task_dir.join("notices")).unwrap_or_default();
        if s.lines().count() >= 2 {
            break s;
        }
        assert!(Instant::now() < deadline, "missing notification: {s}");
        std::thread::sleep(Duration::from_millis(20));
    };
    for (i, (r, text)) in mapped.into_iter().enumerate() {
        let seq = i + 1;
        assert_eq!(r, json!({"ok":true, "seq":seq}));
        let path = inbox.join(format!("{seq:04}.json"));
        let m: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let file = format!("{seq:04}-picture.png");
        assert_eq!(
            (
                m["seq"].clone(),
                m["text"].clone(),
                m["from"].clone(),
                m["files"].clone()
            ),
            (json!(seq), json!(text), json!("user"), json!([file]))
        );
        assert_eq!(std::fs::read(inbox.join(file)).unwrap(), b"test png");
        assert!(
            notices.contains(&format!("Inbox message {seq:04}: read {}", path.display())),
            "{notices}"
        );
    }
    assert_eq!(a.call(r#"{"op":"cancel","mission":0}"#)["ok"], true);
    let r = a.call(&send("finished", json!([])).to_string());
    assert!(r["error"].as_str().unwrap().contains("not running"), "{r}");
    assert!(!inbox.join("0003.json").exists());
}

// ---- liveness and messaging ----

/// The bundled fake worker in `mode` as the only agent, on a short `minute`.
fn fake(mode: &str, minute_ms: u64) -> Config {
    let mut cfg = config();
    cfg.agents[0].cmd = [
        "env",
        &format!("DBOT_FAKE_MODE={mode}"),
        "DBOT_FAKE_DELAY=0",
        "sh",
        dbotd::config::FAKE_WORKER,
    ]
    .map(Into::into)
    .into();
    cfg.minute = Duration::from_millis(minute_ms);
    cfg
}

/// Polls the snapshot until `done` holds for mission 0.
fn wait_until(c: &mut Client, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let s = c.call(r#"{"op":"snapshot"}"#);
        if done(&s["missions"][0]) {
            return s;
        }
        assert!(Instant::now() < deadline, "never matched: {s}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn crashed_worker_is_retried_once_then_blocked_with_its_tail() {
    use dbot_core::{MissionId, TaskId};

    let dir = tempfile::tempdir().unwrap();
    let p = start_with(dir.path(), fake("crash", 600));
    let mut c = Client::new(&p);
    let r = c.call(r#"{"op":"create","title":"t","cwd":"/tmp"}"#);
    assert_eq!(r["ok"], true, "{r}");
    let s = c.wait("blocked");
    let tasks = s["missions"][0]["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 2, "{s}");
    assert_eq!(tasks[0]["status"], "retried");
    assert!(
        tasks[0]["reason"]
            .as_str()
            .unwrap()
            .contains("without result.json"),
        "{s}"
    );
    assert_eq!(tasks[1]["status"], "blocked");
    let summary = tasks[1]["result"]["summary"].as_str().unwrap();
    assert!(summary.contains("without result.json"), "{s}");
    let tail = std::fs::read_to_string(p.task_dir(MissionId(0), TaskId(1)).join("tail.txt"));
    assert!(tail.unwrap().contains("fake crash output"));
}

#[test]
fn silent_worker_gets_one_nudge_then_stalls() {
    use dbot_core::{MissionId, TaskId};

    let dir = tempfile::tempdir().unwrap();
    let mut cfg = fake("silent", 400);
    cfg.idle_nudge_min = 1;
    let p = start_with(dir.path(), cfg);
    let mut c = Client::new(&p);
    let r = c.call(r#"{"op":"create","title":"t","cwd":"/tmp"}"#);
    assert_eq!(r["ok"], true, "{r}");
    let s = wait_until(&mut c, |m| m["tasks"][0]["status"] == "stalled");
    let reason = s["missions"][0]["tasks"][0]["reason"].as_str().unwrap();
    assert!(reason.starts_with("idle"), "{s}");
    let typed = p.task_dir(MissionId(0), TaskId(0)).join("typed");
    // Several more sweeps: still the one nudge.
    std::thread::sleep(Duration::from_millis(1200));
    let typed = std::fs::read_to_string(typed).unwrap();
    assert_eq!(typed.lines().count(), 1, "{typed}");
    assert!(typed.contains("result.json"), "{typed}");
    c.call(r#"{"op":"cancel","mission":0}"#);
}

/// Planner: two independent slices; impl: logs typed lines; others: done.
const TEAM: &str = r#"d=$DBOT_TASK_DIR
case $DBOT_ROLE in
planner) r='{"status":"done","summary":"plan","slices":[{"name":"a","files":["a"]},{"name":"b","files":["b"]}]}' ;;
impl) while IFS= read -r l; do printf '%s\n' "$l" >> "$d/notices"; done; exit ;;
*) r='{"status":"done","summary":"ok"}' ;;
esac
printf '%s' "$r" > "$d/result.json.tmp" && mv "$d/result.json.tmp" "$d/result.json"; sleep 30"#;

#[test]
fn workers_message_each_other_and_the_lead() {
    use dbot_core::{MissionId, TaskId};

    let dir = tempfile::tempdir().unwrap();
    let mut cfg = with_lead(r#"echo "noted""#);
    cfg.plan_approval = false;
    cfg.agents[0].cmd = vec!["sh".into(), "-c".into(), TEAM.into(), "agent".into()];
    let p = start_with(dir.path(), cfg);
    let mut c = Client::new(&p);
    create_ws(&mut c, json!({}));
    let r = c.call(r#"{"op":"create","title":"t","workspace":"w0"}"#);
    assert_eq!(r["ok"], true, "{r}");
    let s = wait_until(&mut c, |m| {
        let tasks = m["tasks"].as_array().unwrap();
        let running = |t: &&Value| t["role"] == "impl" && t["status"] == "running";
        tasks.iter().filter(running).count() == 2
    });
    let ids: Vec<u64> = s["missions"][0]["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["role"] == "impl")
        .map(|t| t["id"].as_u64().unwrap())
        .collect();
    let (a, b) = (ids[0], ids[1]);
    let notices = |t: u64| {
        let f = p.task_dir(MissionId(0), TaskId(t as u32)).join("notices");
        std::fs::read_to_string(f).unwrap_or_default()
    };
    let wait_notices = |t: u64, n: usize| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while notices(t).lines().count() < n {
            assert!(Instant::now() < deadline, "task {t}: {}", notices(t));
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    // Task to task: the recipient sees the sender.
    let r = c.call(&json!({"op":"send","task":b,"from":a,"text":"hello"}).to_string());
    assert_eq!(r["ok"], true, "{r}");
    wait_notices(b, 1);
    assert!(notices(b).starts_with(&format!("[from task {a} impl] Inbox message 0001")));
    let inbox = p
        .task_dir(MissionId(0), TaskId(b as u32))
        .join("inbox/0001.json");
    let m: Value = serde_json::from_slice(&std::fs::read(inbox).unwrap()).unwrap();
    assert_eq!(m["from"], format!("task {a} impl"));

    // Broadcast skips the sender.
    let r = c.call(&json!({"op":"send","broadcast":0,"from":a,"text":"all"}).to_string());
    assert_eq!(r["sent"], 1, "{r}");
    wait_notices(b, 2);
    assert_eq!(notices(a), "");

    // To the lead of the sender's workspace, through the chat queue.
    let r = c.call(&json!({"op":"send","lead":true,"from":a,"text":"done soon"}).to_string());
    assert_eq!(r["ok"], true, "{r}");
    let want = format!("[from task {a} impl] done soon");
    wait_history(&mut c, "w0", |h| texts(h, "user").contains(&want));

    let r = c.call(&json!({"op":"send","task":b,"lead":true,"text":"x"}).to_string());
    assert_eq!(r["ok"], false, "{r}");
    c.call(r#"{"op":"cancel","mission":0}"#);
}

/// Worker stand-in that records how it was launched, then reports done.
const RECORDER: &str = r#"printf '%s\n' "$@" > "$DBOT_TASK_DIR/argv.txt"; printf '%s' "$PI_CODING_AGENT_DIR" > "$DBOT_TASK_DIR/agentdir.txt"; printf '%s' '{"status":"done","summary":"ok","verification":"v"}' > "$DBOT_TASK_DIR/result.json.tmp" && mv "$DBOT_TASK_DIR/result.json.tmp" "$DBOT_TASK_DIR/result.json""#;

/// A user home with two omp MCP servers (`hermes`, `blender`) and two skills.
fn opt_in_home(home: &Path) {
    let agent = home.join(".omp/agent");
    std::fs::create_dir_all(&agent).unwrap();
    std::fs::write(agent.join("agent.db"), "db").unwrap();
    std::fs::write(
        agent.join("mcp.json"),
        r#"{"mcpServers":{"hermes":{"command":"h"},"blender":{"command":"b"}}}"#,
    )
    .unwrap();
    for skill in ["dbot", "other"] {
        let dir = home.join(".agents/skills").join(skill);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "x").unwrap();
    }
}

fn omp_recorder() -> Config {
    Config {
        backend: BackendChoice::Pty,
        impl_agent: "omp".into(),
        review_agent: "omp".into(),
        agents: vec![Agent {
            name: "omp".into(),
            cmd: vec!["sh".into(), "-c".into(), RECORDER.into(), "agent".into()],
            oneshot_cmd: None,
        }],
        ..Config::default()
    }
}

fn run_and_record(c: &mut Client, p: &Paths, extra: Value) -> (Vec<String>, Value) {
    let mut req = json!({"op": "run", "title": "t", "cwd": "/tmp", "agent": "omp"});
    req.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let r = c.call(&req.to_string());
    assert_eq!(r["ok"], true, "{r}");
    let id = r["mission"].as_u64().unwrap();
    let w = c.call(&json!({"op": "wait", "ids": [id]}).to_string());
    assert_eq!(w["runs"][0]["result"]["status"], "done", "{w}");
    let tasks = p.mission_dir(dbot_core::MissionId(id as u32)).join("tasks");
    let task = std::fs::read_dir(tasks)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let argv = std::fs::read_to_string(task.join("argv.txt")).unwrap();
    let agent_dir = std::fs::read_to_string(task.join("agentdir.txt")).unwrap();
    let mcp =
        serde_json::from_slice(&std::fs::read(Path::new(&agent_dir).join("mcp.json")).unwrap())
            .unwrap();
    (argv.lines().map(str::to_owned).collect(), mcp)
}

#[test]
fn spawn_command_has_only_the_opted_in_mcp_servers_and_skills() {
    let dir = tempfile::tempdir().unwrap();
    opt_in_home(&dir.path().join("home"));
    let p = start_with(dir.path(), omp_recorder());
    let mut c = Client::new(&p);

    let (argv, mcp) = run_and_record(&mut c, &p, json!({"mcp": ["hermes"], "skills": ["dbot"]}));
    assert!(argv.contains(&"--skills=dbot".to_owned()), "{argv:?}");
    assert_eq!(mcp["mcpServers"], json!({"hermes": {"command": "h"}}));
    assert_eq!(mcp["disabledServers"], json!(["blender"]));

    let (argv, mcp) = run_and_record(&mut c, &p, json!({}));
    assert!(!argv.iter().any(|a| a.starts_with("--skills")), "{argv:?}");
    assert_eq!(mcp["mcpServers"], json!({}));
    assert_eq!(mcp["disabledServers"], json!(["blender", "hermes"]));
}

#[test]
fn unknown_mcp_server_or_skill_is_refused_at_submit() {
    let dir = tempfile::tempdir().unwrap();
    opt_in_home(&dir.path().join("home"));
    let p = start_with(dir.path(), omp_recorder());
    let mut c = Client::new(&p);
    for (op, field, name) in [
        ("run", "mcp", "nope"),
        ("run", "skills", "nope"),
        ("create", "mcp", "nope"),
        ("create", "skills", "../etc"),
    ] {
        let req = json!({"op": op, "title": "t", "cwd": "/tmp", "agent": "omp", field: [name]});
        let r = c.call(&req.to_string());
        assert_eq!(r["ok"], false, "{op} {field}: {r}");
        assert!(r["error"].as_str().unwrap().contains(name), "{r}");
    }
    assert!(
        c.call(r#"{"op":"snapshot"}"#)["missions"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn mission_opt_ins_survive_a_daemon_restart() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    opt_in_home(root);
    std::fs::create_dir_all(root.join("config/dbot")).unwrap();
    std::fs::write(
        root.join("config/dbot/config.toml"),
        "impl_agent = \"omp\"\nreview_agent = \"omp\"\n[agents.omp]\ncmd = [\"sleep\", \"2\"]\n",
    )
    .unwrap();
    let (d, p) = common::Daemon::start(root, &mut common::daemon_command(root));
    let r = Client::new(&p).call(
        r#"{"op":"create","title":"t","cwd":"/tmp","agent":"omp","mcp":["hermes"],"skills":["dbot"]}"#,
    );
    assert_eq!(r["ok"], true, "{r}");
    drop(d);

    let (_d, p) = common::Daemon::start(root, &mut common::daemon_command(root));
    let s = Client::new(&p).call(r#"{"op":"snapshot"}"#);
    assert_eq!(s["missions"][0]["mcp"], json!(["hermes"]), "{s}");
    assert_eq!(s["missions"][0]["skills"], json!(["dbot"]), "{s}");
}

/// An `omp` stand-in: records its argv (one per line), then acts as the fake worker.
fn omp_stub(root: &Path, top: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let stub = bin.join("omp");
    std::fs::write(
        &stub,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$DBOT_TASK_DIR/argv.txt\"\n\
             DBOT_FAKE_DELAY=0 DBOT_FAKE_QA_FAILS=0 exec sh {}\n",
            dbotd::config::FAKE_WORKER
        ),
    )
    .unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let cfg = format!(
        "# keep me\nimpl_agent = \"omp\"\nreview_agent = \"omp\"\n{top}\n\
         [agents.omp]\ncmd = [{:?}]\n",
        stub
    );
    std::fs::create_dir_all(root.join("config/dbot")).unwrap();
    std::fs::write(root.join("config/dbot/config.toml"), &cfg).unwrap();
    cfg
}

/// Creates a mission with `create`'s extra fields, runs `at_plan_review`, approves, and
/// returns the `--model` each task's `omp` was started with, by role.
fn review_models(
    root: &Path,
    p: &Paths,
    extra: Value,
    at_plan_review: impl FnOnce(&mut Client),
) -> std::collections::BTreeMap<String, Option<String>> {
    let work = root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let mut req = json!({"op": "create", "title": "t", "cwd": work});
    req.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let mut c = Client::new(p);
    let r = c.call(&req.to_string());
    assert_eq!(r["ok"], true, "{r}");
    c.wait("plan_review");
    at_plan_review(&mut c);
    assert_eq!(c.call(r#"{"op":"approve","mission":0}"#)["ok"], true);
    let s = c.wait("done");
    let mut out = std::collections::BTreeMap::new();
    for t in s["missions"][0]["tasks"].as_array().unwrap() {
        let id = dbot_core::TaskId(t["id"].as_u64().unwrap() as _);
        let argv =
            std::fs::read_to_string(p.task_dir(dbot_core::MissionId(0), id).join("argv.txt"))
                .unwrap();
        let lines: Vec<&str> = argv.lines().collect();
        let model = lines
            .iter()
            .position(|l| *l == "--model")
            .map(|i| lines[i + 1].to_owned());
        out.insert(t["role"].as_str().unwrap().to_owned(), model);
    }
    out
}

fn some(m: &str) -> Option<String> {
    Some(m.to_owned())
}

#[test]
fn models_follow_config_then_mission_then_review_override() {
    let top = "impl_model = \"cfg-impl\"\nreview_model = \"cfg-review\"";
    let run = |extra: Value| {
        let dir = tempfile::tempdir().unwrap();
        omp_stub(dir.path(), top);
        let (_d, p) = common::Daemon::start(dir.path(), &mut common::daemon_command(dir.path()));
        review_models(dir.path(), &p, extra, |_| {})
    };

    // Config alone: impl roles get impl_model, the review role review_model.
    let m = run(json!({}));
    assert_eq!(m["planner"], some("cfg-impl"), "{m:?}");
    assert_eq!(m["impl"], some("cfg-impl"), "{m:?}");
    assert_eq!(m["qa_verify"], some("cfg-impl"), "{m:?}");
    assert_eq!(m["qa_review"], some("cfg-review"), "{m:?}");

    // A per-mission --agent/--model moves every role, review included, over the config.
    let m = run(json!({"agent": "omp", "model": "m-all"}));
    assert!(m.values().all(|v| *v == some("m-all")), "{m:?}");

    // A per-mission review override moves only the review role.
    let m = run(json!({"agent": "omp", "model": "m-all",
        "review_agent": "omp", "review_model": "m-rev"}));
    assert_eq!(m["impl"], some("m-all"), "{m:?}");
    assert_eq!(m["qa_review"], some("m-rev"), "{m:?}");

    // Without --model the review override runs the agent's default model.
    let m = run(json!({"review_agent": "omp"}));
    assert_eq!(m["impl"], some("cfg-impl"), "{m:?}");
    assert_eq!(m["qa_review"], None, "{m:?}");
}

#[test]
fn reviewer_change_is_live_persisted_and_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    omp_stub(root, "impl_model = \"cfg-impl\"");
    let file = root.join("config/dbot/config.toml");
    let (d, p) = common::Daemon::start(root, &mut common::daemon_command(root));

    let m = review_models(root, &p, json!({}), |c| {
        let r = c.call(r#"{"op":"reviewer"}"#);
        assert_eq!(r["reviewer"]["agent"], "omp", "{r}");
        assert_eq!(r["reviewer"]["model"], "", "{r}");
        let r = c.call(r#"{"op":"reviewer","agent":"omp","model":"anthropic/claude-sonnet-5-5"}"#);
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["reviewer"]["model"], "anthropic/claude-sonnet-5-5", "{r}");
        let s = c.call(r#"{"op":"snapshot"}"#);
        assert_eq!(s["reviewer"]["model"], "anthropic/claude-sonnet-5-5", "{s}");
        assert_eq!(s["missions"][0]["reviewer"]["agent"], "omp", "{s}");
        assert_eq!(
            s["missions"][0]["reviewer"]["model"], "anthropic/claude-sonnet-5-5",
            "{s}"
        );
    });
    // Tasks that already ran keep their model; the next review task takes the new one.
    assert_eq!(m["planner"], some("cfg-impl"), "{m:?}");
    assert_eq!(m["impl"], some("cfg-impl"), "{m:?}");
    assert_eq!(m["qa_review"], some("anthropic/claude-sonnet-5-5"), "{m:?}");

    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("# keep me\n"), "{text}");
    assert!(text.contains("impl_agent = \"omp\""), "{text}");
    assert!(text.contains("impl_model = \"cfg-impl\""), "{text}");
    assert!(
        text.contains("review_model = \"anthropic/claude-sonnet-5-5\""),
        "{text}"
    );
    assert!(text.contains("[agents.omp]"), "{text}");

    drop(d);
    let (_d, p) = common::Daemon::start(root, &mut common::daemon_command(root));
    let r = Client::new(&p).call(r#"{"op":"reviewer"}"#);
    assert_eq!(r["reviewer"]["agent"], "omp", "{r}");
    assert_eq!(r["reviewer"]["model"], "anthropic/claude-sonnet-5-5", "{r}");

    // Choosing the agent alone drops the model again (and its key).
    let r = Client::new(&p).call(r#"{"op":"reviewer","agent":"omp"}"#);
    assert_eq!(r["reviewer"]["model"], "", "{r}");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains("review_model"), "{text}");
    assert!(text.contains("# keep me"), "{text}");
}

#[test]
fn bad_reviewer_requests_are_refused_and_change_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let before = omp_stub(root, "");
    let (_d, p) = common::Daemon::start(root, &mut common::daemon_command(root));
    let mut c = Client::new(&p);
    for req in [
        r#"{"op":"reviewer","agent":"nope"}"#,
        r#"{"op":"reviewer","model":"m"}"#,
        r#"{"op":"create","title":"t","cwd":"/tmp","review_agent":"nope"}"#,
        r#"{"op":"create","title":"t","cwd":"/tmp","review_model":"m"}"#,
    ] {
        let r = c.call(req);
        assert_eq!(r["ok"], false, "{req}: {r}");
    }
    assert_eq!(
        std::fs::read_to_string(root.join("config/dbot/config.toml")).unwrap(),
        before
    );
    let s = c.call(r#"{"op":"snapshot"}"#);
    assert_eq!(s["missions"].as_array().unwrap().len(), 0, "{s}");
    assert_eq!(s["reviewer"]["agent"], "omp", "{s}");
}

#[test]
fn worker_change_is_live_persisted_and_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    omp_stub(
        root,
        "impl_model = \"cfg-impl\"\nreview_model = \"cfg-review\"",
    );
    let file = root.join("config/dbot/config.toml");
    let (d, p) = common::Daemon::start(root, &mut common::daemon_command(root));

    let m = review_models(root, &p, json!({}), |c| {
        let r = c.call(r#"{"op":"worker"}"#);
        assert_eq!(r["worker"]["agent"], "omp", "{r}");
        assert_eq!(r["worker"]["model"], "cfg-impl", "{r}");
        let r = c.call(r#"{"op":"worker","agent":"omp","model":"new-impl"}"#);
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["worker"]["model"], "new-impl", "{r}");
        let s = c.call(r#"{"op":"snapshot"}"#);
        assert_eq!(s["worker"]["model"], "new-impl", "{s}");
        let agents = s["worker"]["agents"].as_array().unwrap();
        assert!(agents.contains(&json!("omp")), "{s}");
        assert_eq!(s["reviewer"]["model"], "cfg-review", "{s}");
    });
    // Tasks that already ran keep their model; the next impl and QA tasks take the new one.
    assert_eq!(m["planner"], some("cfg-impl"), "{m:?}");
    assert_eq!(m["impl"], some("new-impl"), "{m:?}");
    assert_eq!(m["qa_verify"], some("new-impl"), "{m:?}");
    assert_eq!(m["qa_review"], some("cfg-review"), "{m:?}");

    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("# keep me\n"), "{text}");
    assert!(text.contains("impl_model = \"new-impl\""), "{text}");
    assert!(!text.contains("cfg-impl"), "{text}");
    assert!(text.contains("review_model = \"cfg-review\""), "{text}");
    assert!(text.contains("[agents.omp]"), "{text}");

    drop(d);
    let (_d, p) = common::Daemon::start(root, &mut common::daemon_command(root));
    let r = Client::new(&p).call(r#"{"op":"worker"}"#);
    assert_eq!(r["worker"]["agent"], "omp", "{r}");
    assert_eq!(r["worker"]["model"], "new-impl", "{r}");

    // Choosing the agent alone drops the model again (and its key).
    let r = Client::new(&p).call(r#"{"op":"worker","agent":"omp"}"#);
    assert_eq!(r["worker"]["model"], "", "{r}");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains("impl_model"), "{text}");
    assert!(text.contains("# keep me"), "{text}");

    // Bad requests are refused and change nothing.
    let before = text;
    let mut c = Client::new(&p);
    for req in [
        r#"{"op":"worker","agent":"nope"}"#,
        r#"{"op":"worker","model":"m"}"#,
    ] {
        let r = c.call(req);
        assert_eq!(r["ok"], false, "{req}: {r}");
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
}
