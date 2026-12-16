use std::io::Write;

use dbot_core::mission::{Effect, Input, Mission, Policy};
use dbot_core::{
    BackendKind, Event, MissionId, Phase, ResultStatus, SessionId, Slice, TaskStatus, WorkerResult,
};
use dbotd::paths::Paths;
use dbotd::store::Store;

const POLICY: Policy = Policy {
    max_workers: 4,
    max_rounds: 3,
    plan_approval: false,
};

fn ok() -> WorkerResult {
    WorkerResult {
        status: ResultStatus::Done,
        ..WorkerResult::failed("ok")
    }
}

/// Drives a real mission into Impl round 1 (one QA failure), logging every event.
/// Returns the live mission; the last Impl task is left running.
fn drive(store: &mut Store, m: MissionId) -> Mission {
    let mut mission = Mission::new(m, POLICY);
    let mut out = Vec::new();
    let log = |mission: &mut Mission, out: &mut Vec<Effect>, store: &mut Store| {
        let mut spawned = Vec::new();
        for e in out.drain(..) {
            match e {
                Effect::Emit(ev) => store.append(m, &ev).unwrap(),
                Effect::Spawn { task, .. } => spawned.push(task),
                Effect::NeedApproval => {}
            }
        }
        for (i, task) in spawned.iter().enumerate() {
            let ev = Event::TaskStarted {
                task: *task,
                session: SessionId(i as u32),
                backend: BackendKind::Pty,
                handle: None,
            };
            mission.apply_event(&ev);
            store.append(m, &ev).unwrap();
        }
        spawned
    };
    let created = Event::MissionCreated {
        id: m,
        title: "t".into(),
        cwd: "/tmp".into(),
        workspace: None,
        kind: dbot_core::MissionKind::Full,
        solo: None,
        origin: None,
        mcp: Vec::new(),
        skills: Vec::new(),
        review_agent: None,
        review_model: None,
    };
    mission.apply_event(&created);
    store.append(m, &created).unwrap();
    mission.apply(Input::Start, &mut out);
    let p = log(&mut mission, &mut out, store);
    let plan = WorkerResult {
        slices: Some(vec![Slice {
            name: "a".into(),
            ..Slice::default()
        }]),
        ..ok()
    };
    mission.apply(Input::TaskFinished(p[0], plan), &mut out);
    let r = log(&mut mission, &mut out, store);
    mission.apply(Input::TaskFinished(r[0], ok()), &mut out);
    let i = log(&mut mission, &mut out, store);
    mission.apply(Input::TaskFinished(i[0], ok()), &mut out);
    let qa = log(&mut mission, &mut out, store);
    mission.apply(Input::TaskFinished(qa[0], ok()), &mut out);
    log(&mut mission, &mut out, store);
    mission.apply(
        Input::TaskFinished(qa[1], WorkerResult::failed("bad")),
        &mut out,
    );
    log(&mut mission, &mut out, store);
    assert_eq!((mission.phase, mission.round), (Phase::Impl, 1));
    mission
}

fn restore(paths: &Paths) -> Vec<Mission> {
    Store::replay(paths)
        .unwrap()
        .into_iter()
        .map(|(id, events, _)| {
            let mut m = Mission::new(id, POLICY);
            for ev in &events {
                m.apply_event(ev);
            }
            m.finish_replay();
            m
        })
        .collect()
}

#[test]
fn replay_restores_phase_and_round() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(dir.path());
    let mut store = Store::new(&paths);
    let live = drive(&mut store, MissionId(3));
    drop(store);
    let back = restore(&paths);
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].id, MissionId(3));
    assert_eq!((back[0].phase, back[0].round), (live.phase, live.round));
    assert_eq!(back[0].tasks.len(), live.tasks.len());
    assert_eq!(&*back[0].title, "t");
}

#[test]
fn running_task_becomes_stalled_on_replay() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(dir.path());
    let mut store = Store::new(&paths);
    let live = drive(&mut store, MissionId(0));
    let last = live.tasks.last().unwrap();
    assert_eq!(last.status, TaskStatus::Running);
    let back = restore(&paths);
    let t = back[0].task(last.id).unwrap();
    assert_eq!(t.status, TaskStatus::Stalled);
    assert_eq!(back[0].tasks[0].status, TaskStatus::Done);
    // Every line carries a timestamp next to the event.
    let log =
        std::fs::read_to_string(paths.mission_dir(MissionId(0)).join("events.jsonl")).unwrap();
    let first: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert!(first["ts"].as_u64().unwrap() > 1_700_000_000_000, "{first}");
    assert_eq!(first["t"], "MissionCreated");
}

#[test]
fn truncated_last_line_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(dir.path());
    let mut store = Store::new(&paths);
    let live = drive(&mut store, MissionId(1));
    drop(store);
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(paths.mission_dir(MissionId(1)).join("events.jsonl"))
        .unwrap();
    f.write_all(br#"{"t":"PhaseEntered","mission":1,"pha"#)
        .unwrap();
    drop(f);
    let back = restore(&paths);
    assert_eq!((back[0].phase, back[0].round), (live.phase, live.round));
}

/// A log from before workspaces replays as a workspace-less mission; a new one keeps its workspace.
#[test]
fn old_log_replays_without_workspace_and_new_log_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(dir.path());
    for (id, created) in [
        (
            0,
            r#"{"ts":1,"t":"MissionCreated","id":0,"title":"old","cwd":"/tmp","isolate":false}"#,
        ),
        (
            1,
            r#"{"ts":1,"t":"MissionCreated","id":1,"title":"new","cwd":"/tmp","workspace":"w4"}"#,
        ),
    ] {
        let d = paths.mission_dir(MissionId(id));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("events.jsonl"), format!("{created}\n")).unwrap();
    }
    let back = restore(&paths);
    assert_eq!(back.len(), 2);
    assert_eq!(back[0].workspace, None);
    assert_eq!(back[1].workspace, Some(dbot_core::WsId(4)));
}

/// Logs from before `--mcp`/`--skill` replay with no opt-ins; new ones keep theirs.
#[test]
fn old_log_replays_without_opt_ins_and_new_log_keeps_them() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(dir.path());
    let solo = r#""kind":"solo","solo":{"agent":"omp","model":"","worker":null,"after":[],"qa":false,"files":[]"#;
    for (id, created) in [
        (0, format!(r#"{{"ts":1,"t":"MissionCreated","id":0,"title":"old","cwd":"/tmp",{solo}}}}}"#)),
        (1, r#"{"ts":1,"t":"MissionCreated","id":1,"title":"old","cwd":"/tmp"}"#.to_owned()),
        (
            2,
            format!(r#"{{"ts":1,"t":"MissionCreated","id":2,"title":"new","cwd":"/tmp",{solo},"mcp":["hermes"],"skills":["dbot"]}}}}"#),
        ),
        (
            3,
            r#"{"ts":1,"t":"MissionCreated","id":3,"title":"new","cwd":"/tmp","mcp":["blender"],"skills":["x"]}"#.to_owned(),
        ),
    ] {
        let d = paths.mission_dir(MissionId(id));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("events.jsonl"), format!("{created}\n")).unwrap();
    }
    let back = restore(&paths);
    assert_eq!(back.len(), 4);
    let solo = |m: &Mission| m.solo.as_ref().map(|s| (s.mcp.clone(), s.skills.clone()));
    assert_eq!(solo(&back[0]), Some((vec![], vec![])));
    assert!(back[1].mcp.is_empty() && back[1].skills.is_empty());
    assert_eq!(
        solo(&back[2]),
        Some((vec!["hermes".into()], vec!["dbot".into()]))
    );
    assert_eq!(
        (&*back[3].mcp, &*back[3].skills),
        (&["blender".into()][..], &["x".into()][..])
    );
}
