use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn dbot(root: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_dbot"));
    c.env("HOME", root)
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_RUNTIME_DIR", root.join("run"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env_remove("DBOT_FAKE")
        .env_remove("DBOT_FAKE_LEAD");
    // A test run inside a Dbot worker must not inherit that worker's identity.
    for (key, _) in std::env::vars_os().filter(|(k, _)| k.to_string_lossy().starts_with("DBOT_")) {
        c.env_remove(key);
    }
    c
}

#[test]
fn status_json_lists_created_mission() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("config/dbot")).unwrap();
    fs::create_dir_all(root.join("run")).unwrap();
    // A worker that never reports keeps the mission in Plan (the prompt arg lands in $0).
    fs::write(
        root.join("config/dbot/config.toml"),
        "impl_agent = \"idle\"\nreview_agent = \"idle\"\n\
         [agents.idle]\ncmd = [\"sh\", \"-c\", \"sleep 30\"]\n",
    )
    .unwrap();
    let _d = Daemon(
        dbot(root)
            .arg("daemon")
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !root.join("run/dbot.sock").exists() {
        assert!(Instant::now() < deadline, "daemon did not start");
        std::thread::sleep(Duration::from_millis(20));
    }

    let out = dbot(root)
        .args(["mission", "create", "add a.txt", "--cwd", "/tmp"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "mission 0");

    let out = dbot(root).args(["status", "--json"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["backend"], "pty");
    assert_eq!(v["missions"][0]["title"], "add a.txt");
    assert_eq!(v["missions"][0]["phase"], "plan");

    let out = dbot(root).arg("status").output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("add a.txt") && text.contains("planner"),
        "{text}"
    );

    // Errors from the daemon reach the user as a failing exit code.
    let out = dbot(root).args(["approve", "0"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not waiting"));
}

#[test]
fn fake_is_refused_outside_developer_test_mode() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("config/dbot")).unwrap();
    fs::create_dir_all(root.join("run")).unwrap();

    let help = daemon_exit(dbot(root).args(["daemon", "--help"]));
    assert!(help.status.success(), "{help:?}");
    assert!(!String::from_utf8_lossy(&help.stdout).contains("--fake"));
    let out = run(root, &["x", "--agent", "fake"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("invalid value 'fake'"));

    for config in [
        "impl_agent = \"fake\"",
        "review_agent = \"fake\"",
        "[agents.fake]\ncmd = [\"false\"]",
    ] {
        fs::write(root.join("config/dbot/config.toml"), config).unwrap();
        let out = daemon_exit(dbot(root).arg("daemon"));
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{out:?}");
        assert!(
            err.contains("agent \"fake\" is only available in developer test mode"),
            "{err}"
        );
        assert!(!root.join("run/dbot.sock").exists());
    }
}

fn daemon_exit(cmd: &mut Command) -> std::process::Output {
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("daemon did not exit");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

#[test]
fn broken_config_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("config/dbot")).unwrap();
    fs::create_dir_all(root.join("run")).unwrap();
    fs::write(
        root.join("config/dbot/config.toml"),
        "backend = \"pty\"\nmax_workers = 300\n",
    )
    .unwrap();
    // Auto-start refuses instead of running the default agents.
    let out = dbot(root).arg("status").output().unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("config.toml") && err.contains("line 2"),
        "{err}"
    );
    assert!(!root.join("run/dbot.sock").exists());
    let out = daemon_exit(dbot(root).arg("daemon"));
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("line 2"));
}

fn ok(c: &mut Command) -> String {
    let out = c.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// `DBOT_FAKE_LEAD=1`: ws create, chat (the fake lead starts a mission), approve, done.
#[test]
fn chat_with_the_fake_lead_runs_a_mission_to_done() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("run")).unwrap();
    fs::create_dir_all(root.join("config/dbot")).unwrap();
    fs::write(
        root.join("config/dbot/config.toml"),
        "impl_agent = \"fake\"\nreview_agent = \"fake\"\n",
    )
    .unwrap();
    let work = root.join("x");
    fs::create_dir(&work).unwrap();
    let _d = Daemon(
        dbot(root)
            .env("DBOT_FAKE_LEAD", "1")
            .env("DBOT_FAKE_DELAY", "0")
            .arg("daemon")
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !root.join("run/dbot.sock").exists() {
        assert!(Instant::now() < deadline, "daemon did not start");
        std::thread::sleep(Duration::from_millis(20));
    }

    let work_s = work.to_str().unwrap();
    let out = ok(dbot(root).args([
        "ws", "create", "demo", "--cwd", work_s, "--notes", "be terse", "--model", "opus",
        "--effort", "high",
    ]));
    assert!(out.starts_with("workspace w0"), "{out}");
    let list = ok(dbot(root).args(["ws", "list"]));
    assert!(
        list.contains("w0 demo") && list.contains("model: opus  effort: high"),
        "{list}"
    );
    // The daemon refuses what could not be passed on to an agent.
    for bad in [["--model", "-x"], ["--effort", "extreme"]] {
        let out = dbot(root)
            .args(["ws", "create", "bad", "--cwd", work_s])
            .args(bad)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{bad:?}");
    }

    // The reply names the mission the lead started.
    let reply = ok(dbot(root).args(["chat", "w0", "a.txt 만들기"]));
    assert!(reply.contains("미션 0 시작했습니다"), "{reply}");
    let status = |root: &Path| -> Value {
        serde_json::from_str(&ok(dbot(root).args(["status", "--json"]))).unwrap()
    };
    let wait = |phase: &str| {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let s = status(root);
            if s["missions"][0]["phase"] == phase {
                return s;
            }
            assert!(Instant::now() < deadline, "never reached {phase}: {s}");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let s = wait("plan_review");
    assert_eq!(s["missions"][0]["workspace"], "w0");
    assert_eq!(s["missions"][0]["title"], "a.txt 만들기");
    assert_eq!(s["workspaces"][0]["notes"], "be terse");

    // Approving through the lead works too.
    let reply = ok(dbot(root).args(["chat", "w0", "승인 0"]));
    assert!(reply.contains("승인했습니다"), "{reply}");
    wait("done");
    assert!(work.join("a.txt").exists());

    let log = fs::read_to_string(root.join("state/dbot/workspaces/w0/chat.jsonl")).unwrap();
    let lines: Vec<Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let has = |role: &str, text: &str| {
        lines
            .iter()
            .any(|m| m["role"] == role && m["text"].as_str().unwrap().contains(text))
    };
    assert!(has("user", "a.txt 만들기"), "{log}");
    assert!(has("lead", "미션 0 시작했습니다"), "{log}");
    assert!(has("system", "mission m0: 계획 승인 대기"), "{log}");
    assert!(has("system", "mission m0: 완료"), "{log}");

    assert!(ok(dbot(root).args(["status"])).contains("(w0)"));
    assert!(ok(dbot(root).args(["ws", "rm", "w0"])).contains("untouched"));
    assert_eq!(ok(dbot(root).args(["ws", "list"])), "no workspaces");
}

fn fake_daemon(root: &Path) -> Daemon {
    let config = root.join("config/dbot");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        "backend = \"pty\"\nmax_workers = 3\n[routing]\nsimple = \"simple-model\"\n",
    )
    .unwrap();
    let run = root.join("run");
    fs::create_dir_all(&run).unwrap();
    match fs::remove_file(run.join("dbot.sock")) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => panic!("{e}"),
    }
    let daemon = Daemon(
        dbot(root)
            .env("DBOT_FAKE_DELAY", "0")
            .args(["daemon", "--fake"])
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    while !run.join("dbot.sock").exists() {
        assert!(Instant::now() < deadline, "daemon failed to start");
        std::thread::sleep(Duration::from_millis(10));
    }
    daemon
}

fn request(root: &Path, req: &str) -> BufReader<UnixStream> {
    let mut socket = UnixStream::connect(root.join("run/dbot.sock")).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    writeln!(socket, "{req}").unwrap();
    BufReader::new(socket)
}

fn record(socket: &mut BufReader<UnixStream>) -> Value {
    let mut line = String::new();
    assert_ne!(socket.read_line(&mut line).unwrap(), 0, "daemon closed");
    serde_json::from_str(&line).unwrap()
}

fn run(root: &Path, args: &[&str]) -> Command {
    let mut cmd = dbot(root);
    cmd.current_dir(root).arg("run").args(args);
    cmd
}

#[test]
fn solo_exit_codes_retry_cancel_and_qa() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let _daemon = fake_daemon(root);
    let failed = run(root, &["fake:fail-once", "--json"]).output().unwrap();
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    let result: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(result["status"], "failed");
    ok(dbot(root).args(["retry", "0"]));
    let done = ok(dbot(root).args(["wait", "0", "--json"]));
    let done: Value = serde_json::from_str(&done).unwrap();
    assert_eq!(done[0]["result"]["summary"], "retry worked");
    let blocked = run(root, &["fake:blocked", "--json"]).output().unwrap();
    assert_eq!(blocked.status.code(), Some(2), "{blocked:?}");
    let after = run(root, &["must not start", "--after", "1", "--json"])
        .output()
        .unwrap();
    assert_eq!(after.status.code(), Some(2), "{after:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&after.stdout).unwrap()["summary"],
        "prerequisite run 1 did not succeed"
    );
    assert!(!root.join("hello.txt").exists());
    let id = ok(&mut run(root, &["fake:ask", "--detach"]));
    ok(dbot(root).args(["cancel", &id]));
    let cancelled = dbot(root).args(["wait", &id, "--json"]).output().unwrap();
    assert_eq!(cancelled.status.code(), Some(2));
    assert_eq!(
        serde_json::from_slice::<Value>(&cancelled.stdout).unwrap()[0]["cancelled"],
        true
    );
    let with_qa = ok(&mut run(root, &["write it", "--qa", "--json"]));
    let with_qa: Value = serde_json::from_str(&with_qa).unwrap();
    assert_eq!(with_qa["summary"], "wrote hello.txt");
    assert_eq!(with_qa["verification"], "verified");
    assert_eq!(fs::read_to_string(root.join("hello.txt")).unwrap(), "hi\n");
}

#[test]
fn solo_wait_wakes_and_named_worker_reuses_context_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let daemon = fake_daemon(root);
    let first = ok(&mut run(
        root,
        &[
            "fake:ask",
            "--worker",
            "dev",
            "--difficulty",
            "simple",
            "--detach",
        ],
    ));
    let second = ok(&mut run(
        root,
        &["fake:recall", "--worker", "dev", "--detach"],
    ));
    let after = ok(&mut run(
        root,
        &["write next", "--after", &first, "--detach"],
    ));
    let mut sub = request(root, r#"{"op":"subscribe"}"#);
    let snapshot = record(&mut sub);
    assert_eq!(snapshot["missions"][0]["kind"], "solo");
    assert_eq!(snapshot["missions"][1]["tasks"][0]["status"], "queued");
    assert_eq!(snapshot["missions"][2]["tasks"][0]["status"], "queued");
    if snapshot["missions"][0]["tasks"][0]["ask"].is_null() {
        loop {
            let ev = record(&mut sub);
            if ev["event"]["t"] == "AskRaised" && ev["event"]["task"] == 0 {
                break;
            }
        }
    }
    let mut waiter = request(root, r#"{"op":"wait"}"#);
    waiter
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(40)))
        .unwrap();
    assert_eq!(
        waiter.read_line(&mut String::new()).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    waiter
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    ok(dbot(root).args(["answer", "0", "tabs"]));
    let settled = record(&mut waiter);
    assert_eq!(settled["runs"][0]["result"]["summary"], "tabs");
    assert_eq!(settled["runs"][1]["id"].to_string(), second);
    assert_eq!(settled["runs"][1]["result"]["summary"], "remembered tabs");
    assert_eq!(settled["runs"][2]["id"].to_string(), after);
    assert_eq!(settled["runs"][2]["result"]["summary"], "wrote hello.txt");
    let list =
        |root| serde_json::from_str::<Value>(&ok(dbot(root).args(["workers", "--json"]))).unwrap();
    let workers = list(root);
    let handle = workers[0]["session"].as_str().unwrap();
    assert_eq!(workers[0]["model"], "simple-model");
    assert_eq!(workers[0]["busy"], false);
    drop(sub);
    drop(waiter);
    drop(daemon);
    let _daemon = fake_daemon(root);
    let third = ok(&mut run(
        root,
        &["fake:recall", "--worker", "dev", "--json"],
    ));
    assert_eq!(
        serde_json::from_str::<Value>(&third).unwrap()["summary"],
        "remembered tabs"
    );
    assert_eq!(list(root)[0]["session"], handle);
    assert_eq!(ok(dbot(root).args(["wait", "--all", "--json"])), "[]");
}

#[test]
fn solo_worktree_and_attachments_use_the_submitted_paths() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let _daemon = fake_daemon(root);
    ok(Command::new("git")
        .current_dir(root)
        .args(["init", "--quiet"]));
    ok(Command::new("git").current_dir(root).args([
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--quiet",
        "--allow-empty",
        "-m",
        "initial",
    ]));
    fs::write(root.join("spec.md"), "write a file").unwrap();
    fs::write(root.join("notes.txt"), "hello").unwrap();
    let id = ok(&mut run(
        root,
        &[
            "@spec.md",
            "--file",
            "notes.txt",
            "--worktree",
            "new",
            "--name",
            "work",
            "--worker",
            "dev",
            "--detach",
        ],
    ));
    ok(dbot(root).args(["wait", &id]));
    assert!(!root.join("hello.txt").exists());
    assert_eq!(
        fs::read_to_string(root.join("data/dbot/worktrees/run-0-work/hello.txt")).unwrap(),
        "hi\n"
    );
    let inbox = root.join("state/dbot/missions/0/inbox");
    assert_eq!(
        fs::read_to_string(inbox.join("0001-spec.md")).unwrap(),
        "write a file"
    );
    assert_eq!(
        fs::read_to_string(inbox.join("0001-notes.txt")).unwrap(),
        "hello"
    );
    let recalled = ok(&mut run(
        root,
        &["fake:recall", "--worker", "dev", "--json"],
    ));
    assert_eq!(
        serde_json::from_str::<Value>(&recalled).unwrap()["summary"],
        "remembered hello.txt"
    );
}

#[test]
fn reviewer_command_shows_sets_and_status_lists_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("config/dbot")).unwrap();
    fs::create_dir_all(root.join("run")).unwrap();
    let config = "# mine\nimpl_agent = \"idle\"\nreview_agent = \"idle\"\n\
                  [agents.idle]\ncmd = [\"sh\", \"-c\", \"sleep 30\"]\n";
    fs::write(root.join("config/dbot/config.toml"), config).unwrap();
    let start = |root: &Path| {
        let d = Daemon(
            dbot(root)
                .arg("daemon")
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while UnixStream::connect(root.join("run/dbot.sock")).is_err() {
            assert!(Instant::now() < deadline, "daemon did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        d
    };
    let out = |args: &[&str]| {
        let o = dbot(root).args(args).output().unwrap();
        (
            o.status.success(),
            String::from_utf8_lossy(&o.stdout).into_owned(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
        )
    };
    let d = start(root);
    assert_eq!(out(&["reviewer"]).1, "reviewer: idle (default model)\n");
    let (ok, text, err) = out(&["reviewer", "idle", "--model", "m1"]);
    assert!(ok, "{err}");
    assert_eq!(text, "reviewer: idle m1\n");
    assert!(!out(&["reviewer", "nope"]).0);
    assert!(!out(&["reviewer", "--model", "m"]).0);
    assert!(
        !out(&[
            "mission",
            "create",
            "t",
            "--cwd",
            "/tmp",
            "--review-model",
            "m"
        ])
        .0
    );
    let (ok, text, err) = out(&[
        "mission",
        "create",
        "t",
        "--cwd",
        "/tmp",
        "--review-agent",
        "idle",
        "--review-model",
        "m2",
    ]);
    assert!(ok, "{text}{err}");
    assert_eq!(out(&["worker"]).1, "worker: idle (default model)\n");
    let (ok, text, err) = out(&["worker", "idle", "--model", "w1"]);
    assert!(ok, "{err}");
    assert_eq!(text, "worker: idle w1\n");
    assert!(!out(&["worker", "nope"]).0);
    assert!(!out(&["worker", "--model", "m"]).0);
    let status = out(&["status"]).1;
    assert!(status.contains("reviewer: idle m1"), "{status}");
    assert!(status.contains("   reviewer: idle m2"), "{status}");
    assert!(status.contains("worker: idle w1"), "{status}");

    drop(d);
    let _d = start(root);
    assert_eq!(out(&["reviewer"]).1, "reviewer: idle m1\n");
    assert_eq!(out(&["worker"]).1, "worker: idle w1\n");
    let saved = fs::read_to_string(root.join("config/dbot/config.toml")).unwrap();
    assert!(saved.starts_with("# mine\n"), "{saved}");
    assert!(saved.contains("[agents.idle]"), "{saved}");
}
