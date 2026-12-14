use std::fs;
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
        .env("XDG_CONFIG_HOME", root.join("config"));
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
        "backend = \"pty\"\nimpl_agent = \"idle\"\nreview_agent = \"idle\"\n\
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
    let out = dbot(root).arg("daemon").output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("line 2"));
}

fn ok(c: &mut Command) -> String {
    let out = c.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// `dbot daemon --fake`: ws create, chat (the fake lead starts a mission), approve, done.
#[test]
fn chat_with_the_fake_lead_runs_a_mission_to_done() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("run")).unwrap();
    let work = root.join("x");
    fs::create_dir(&work).unwrap();
    let _d = Daemon(
        dbot(root)
            .env("DBOT_FAKE_DELAY", "0")
            .args(["daemon", "--fake"])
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
