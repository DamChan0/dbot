//! Full mission through the real daemon, PTY backend and the scripted fake worker.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use dbotd::config::{BackendChoice, Config};
use dbotd::paths::Paths;
use serde_json::Value;

fn call(p: &Paths, req: &str) -> Value {
    let mut s = UnixStream::connect(&p.socket).unwrap();
    writeln!(s, "{req}").unwrap();
    let mut l = String::new();
    BufReader::new(s).read_line(&mut l).unwrap();
    serde_json::from_str(&l).unwrap()
}

fn wait_phase(p: &Paths, want: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let s = call(p, r#"{"op":"snapshot"}"#);
        let m = &s["missions"][0];
        if m["phase"] == want {
            return m.clone();
        }
        assert!(
            Instant::now() < deadline && m["phase"] != "blocked",
            "waiting for {want}: {m:#}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn e2e_full_mission_with_qa_retry() {
    // SAFETY: set before the daemon spawns any thread; read by worker processes only.
    unsafe {
        std::env::set_var("DBOT_FAKE_DELAY", "0");
        std::env::set_var("DBOT_FAKE_QA_FAILS", "1");
    }
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    fs::create_dir_all(&work).unwrap();
    let paths = Paths::under(dir.path());
    let mut cfg = Config {
        backend: BackendChoice::Pty,
        ..Config::default()
    };
    cfg.use_fake();
    let p = paths.clone();
    std::thread::spawn(move || dbotd::actor::run_blocking(cfg, p));
    let deadline = Instant::now() + Duration::from_secs(5);
    while UnixStream::connect(&paths.socket).is_err() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }

    let req = serde_json::json!({"op": "create", "title": "two files", "cwd": work});
    assert_eq!(call(&paths, &req.to_string())["ok"], true);
    let m = wait_phase(&paths, "plan_review");
    assert_eq!(m["slices"].as_array().unwrap().len(), 2);
    assert_eq!(call(&paths, r#"{"op":"approve","mission":0}"#)["ok"], true);
    let m = wait_phase(&paths, "done");

    assert_eq!(m["round"], 1);
    // a.txt was redone after QA failed it; b.txt only once.
    assert_eq!(
        fs::read_to_string(work.join("a.txt")).unwrap(),
        "round 0\nround 1\n"
    );
    assert_eq!(fs::read_to_string(work.join("b.txt")).unwrap(), "round 0\n");
    // The fake worker exits after each task, so round 1 cannot resume its session: the fresh
    // one gets the previous attempt and the QA findings in its prompt.
    let rework = m["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["role"] == "impl" && t["round"] == 1)
        .unwrap();
    let id = rework["id"].as_u64().unwrap() as u32;
    let prompt = fs::read_to_string(
        paths
            .task_dir(dbot_core::MissionId(0), dbot_core::TaskId(id))
            .join("prompt.md"),
    )
    .unwrap();
    assert!(
        prompt.contains("previous attempt on this slice") && prompt.contains("a.txt incomplete"),
        "{prompt}"
    );
    let log = fs::read_to_string(
        paths
            .mission_dir(dbot_core::MissionId(0))
            .join("events.jsonl"),
    )
    .unwrap();
    let phases: Vec<(String, u64)> = log
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|e| e["t"] == "PhaseEntered")
        .map(|e| {
            (
                e["phase"].as_str().unwrap().into(),
                e["round"].as_u64().unwrap(),
            )
        })
        .collect();
    let want = [
        ("plan", 0),
        ("plan_review", 0),
        ("recon", 0),
        ("impl", 0),
        ("qa", 0),
        ("impl", 1),
        ("qa", 1),
        ("done", 1),
    ];
    assert_eq!(
        phases,
        want.map(|(p, r)| (p.to_string(), r)).to_vec(),
        "{log}"
    );
}
