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
