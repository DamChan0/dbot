use dbot_core::{MissionId, TaskId};
use dbotd::gsched::Gate;

fn t(m: u32, i: u16) -> TaskId {
    TaskId::new(MissionId(m), i)
}

#[test]
fn global_cap_holds() {
    let mut g = Gate::default();
    for i in 0..5 {
        g.push(t(1, i), ());
    }
    assert!(g.pop(2, &[t(9, 0), t(9, 1)]).is_none());
    assert_eq!(g.len(), 5);
    assert!(g.pop(3, &[t(9, 0), t(9, 1)]).is_some());
}

#[test]
fn fewest_running_mission_goes_first() {
    let mut g = Gate::default();
    g.push(t(1, 5), ()); // mission 1 queued first but already runs two
    g.push(t(2, 0), ());
    let next = g.pop(8, &[t(1, 0), t(1, 1)]).unwrap().0;
    assert_eq!(next, t(2, 0));
}

#[test]
fn ties_keep_arrival_order() {
    let mut g = Gate::default();
    g.push(t(3, 0), ());
    g.push(t(1, 0), ());
    assert_eq!(g.pop(4, &[]).unwrap().0, t(3, 0));
    assert_eq!(g.pop(4, &[]).unwrap().0, t(1, 0));
}

#[test]
fn no_starvation_and_cap_never_exceeded() {
    // Mission 1 floods 20 tasks, missions 2 and 3 one each; each tick one task finishes.
    let mut g = Gate::default();
    for i in 0..20 {
        g.push(t(1, i), ());
    }
    g.push(t(2, 0), ());
    g.push(t(3, 0), ());
    let (cap, mut running, mut started) = (3, Vec::new(), Vec::new());
    while !g.is_empty() || !running.is_empty() {
        while let Some((id, ())) = g.pop(cap, &running) {
            running.push(id);
            started.push(id);
            assert!(running.len() <= cap);
        }
        running.remove(0);
    }
    assert_eq!(started.len(), 22);
    let pos = |m| {
        started
            .iter()
            .position(|x| x.mission() == MissionId(m))
            .unwrap()
    };
    assert!(
        pos(2) < 4 && pos(3) < 5,
        "late missions wait only for free slots"
    );
}

#[test]
fn purge_and_remove_drop_queued_tasks() {
    let mut g = Gate::default();
    g.push(t(1, 0), ());
    g.push(t(1, 1), ());
    g.push(t(2, 0), ());
    g.remove(t(1, 1));
    g.purge(MissionId(1));
    assert_eq!(g.len(), 1);
    assert_eq!(g.pop(4, &[]).unwrap().0, t(2, 0));
}

mod common;

#[test]
fn daemon_never_runs_more_workers_than_the_global_cap() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    let call = |p: &dbotd::paths::Paths, req: &str| -> serde_json::Value {
        let mut s = UnixStream::connect(&p.socket).unwrap();
        writeln!(s, "{req}").unwrap();
        let mut l = String::new();
        BufReader::new(s).read_line(&mut l).unwrap();
        serde_json::from_str(&l).unwrap()
    };
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let config = dir.path().join("config/dbot");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "max_total_workers = 1\nplan_approval = false\n",
    )
    .unwrap();
    let (_daemon, paths) = common::Daemon::start(
        dir.path(),
        common::daemon_command(dir.path())
            .env("DBOT_FAKE", "1")
            .env("DBOT_FAKE_DELAY", "0"),
    );
    for title in ["one", "two"] {
        let req = serde_json::json!({"op": "create", "title": title, "cwd": work});
        assert_eq!(call(&paths, &req.to_string())["ok"], true);
    }
    let (mut peak, deadline) = (0, Instant::now() + Duration::from_secs(60));
    loop {
        let s = call(&paths, r#"{"op":"snapshot"}"#);
        let ms = s["missions"].as_array().unwrap();
        let running = ms
            .iter()
            .flat_map(|m| m["tasks"].as_array().unwrap())
            .filter(|t| t["status"] == "running")
            .count();
        peak = peak.max(running);
        assert!(running <= 1, "{running} workers running: {s:#}");
        if ms.len() == 2 && ms.iter().all(|m| m["phase"] == "done") {
            break;
        }
        assert!(Instant::now() < deadline, "missions did not finish: {s:#}");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(peak, 1);
}
