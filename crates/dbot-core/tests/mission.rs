use dbot_core::mission::{Effect, Input, Mission, Policy};
use dbot_core::sched::normalize_slices;
use dbot_core::{
    BackendKind, Event, MissionId, Phase, ResultStatus, Role, SessionId, Slice, TaskId, TaskStatus,
    WorkerResult,
};
use smallvec::{SmallVec, smallvec};

type Spawn = (TaskId, Role, Option<u16>, Option<SessionId>);

fn policy(plan_approval: bool) -> Policy {
    Policy {
        max_workers: 4,
        max_rounds: 3,
        plan_approval,
    }
}

fn ok() -> WorkerResult {
    WorkerResult {
        status: ResultStatus::Done,
        ..WorkerResult::failed("ok")
    }
}

fn slice(name: &str, files: &[&str], deps: &[u16]) -> Slice {
    Slice {
        name: name.into(),
        files: files.iter().map(|&f| f.into()).collect(),
        deps: deps.iter().copied().collect(),
    }
}

fn plan(slices: Vec<Slice>) -> WorkerResult {
    WorkerResult {
        slices: Some(slices),
        ..ok()
    }
}

fn qa_fail(failed: &[u16]) -> WorkerResult {
    WorkerResult {
        failed_slices: failed.iter().copied().collect(),
        ..WorkerResult::failed("qa found issues")
    }
}

/// Drives the mission and records spawns; every spawned task is started on a fresh session.
struct Harness {
    m: Mission,
    out: Vec<Effect>,
    next_session: u32,
    approvals: usize,
}

impl Harness {
    fn new(p: Policy) -> Self {
        Harness {
            m: Mission::new(MissionId(1), p),
            out: Vec::new(),
            next_session: 0,
            approvals: 0,
        }
    }

    fn apply(&mut self, input: Input) -> Vec<Spawn> {
        self.out.clear();
        self.m.apply(input, &mut self.out);
        self.approvals += self
            .out
            .iter()
            .filter(|e| **e == Effect::NeedApproval)
            .count();
        let spawns: Vec<Spawn> = self
            .out
            .iter()
            .filter_map(|e| match *e {
                Effect::Spawn {
                    task,
                    role,
                    slice,
                    resume,
                } => Some((task, role, slice, resume)),
                _ => None,
            })
            .collect();
        for &(task, _, _, resume) in &spawns {
            let session = resume.unwrap_or_else(|| {
                self.next_session += 1;
                SessionId(self.next_session)
            });
            self.m.apply_event(&Event::TaskStarted {
                task,
                session,
                backend: BackendKind::Pty,
                handle: None,
            });
        }
        spawns
    }

    fn finish(&mut self, task: TaskId, r: WorkerResult) -> Vec<Spawn> {
        self.apply(Input::TaskFinished(task, r))
    }

    fn need_approval(&self) -> bool {
        self.out.contains(&Effect::NeedApproval)
    }

    /// Runs Plan (with `slices`) -> Approve -> Recon; returns the Impl spawns.
    fn run_to_impl(&mut self, slices: Vec<Slice>) -> Vec<Spawn> {
        let p = self.apply(Input::Start);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].1, Role::Planner);
        self.finish(p[0].0, plan(slices));
        let r = if self.m.policy.plan_approval {
            assert!(self.need_approval());
            assert_eq!(self.m.phase, Phase::PlanReview);
            self.apply(Input::Approve)
        } else {
            self.out
                .iter()
                .filter_map(|e| match *e {
                    Effect::Spawn {
                        task,
                        role,
                        slice,
                        resume,
                    } => Some((task, role, slice, resume)),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].1, Role::Recon);
        assert_eq!(self.m.phase, Phase::Recon);
        let impls = self.finish(r[0].0, ok());
        assert_eq!(self.m.phase, Phase::Impl);
        impls
    }

    fn session_of(&self, slice: u16) -> SessionId {
        self.m
            .tasks
            .iter()
            .find(|t| t.role == Role::Impl && t.slice == Some(slice))
            .and_then(|t| t.session)
            .unwrap()
    }
}

fn roles(s: &[Spawn]) -> Vec<Role> {
    s.iter().map(|s| s.1).collect()
}

fn two_slices() -> Vec<Slice> {
    vec![slice("a", &["a.rs"], &[]), slice("b", &["b.rs"], &[])]
}

#[test]
fn happy_path_two_slices() {
    let mut h = Harness::new(policy(true));
    let impls = h.run_to_impl(two_slices());
    assert_eq!(roles(&impls), [Role::Impl, Role::Impl]);
    assert!(h.finish(impls[0].0, ok()).is_empty());
    let qa = h.finish(impls[1].0, ok());
    assert_eq!(h.m.phase, Phase::Qa);
    assert_eq!(roles(&qa), [Role::QaVerify, Role::QaReview]);
    h.finish(qa[0].0, ok());
    assert_eq!(h.m.phase, Phase::Qa);
    h.finish(qa[1].0, ok());
    assert_eq!(h.m.phase, Phase::Done);
    assert_eq!(h.m.round, 0);
}

#[test]
fn ui_change_adds_qa_ui() {
    let mut h = Harness::new(policy(false));
    let p = h.apply(Input::Start);
    h.finish(
        p[0].0,
        WorkerResult {
            ui_change: true,
            ..plan(vec![slice("a", &[], &[])])
        },
    );
    let r = h.m.tasks.iter().find(|t| t.role == Role::Recon).unwrap().id;
    let i = h.finish(r, ok());
    let qa = h.finish(i[0].0, ok());
    assert_eq!(roles(&qa), [Role::QaVerify, Role::QaReview, Role::QaUi]);
}

#[test]
fn approval_off_skips_review() {
    let mut h = Harness::new(policy(false));
    h.run_to_impl(two_slices());
    assert_eq!(h.approvals, 0);
    assert!(!h.m.tasks.is_empty());
}

#[test]
fn reject_reruns_planner() {
    let mut h = Harness::new(policy(true));
    let p = h.apply(Input::Start);
    h.finish(p[0].0, plan(two_slices()));
    let again = h.apply(Input::Reject("split b".into()));
    assert_eq!(h.m.phase, Phase::Plan);
    assert_eq!(roles(&again), [Role::Planner]);
    assert_eq!(h.m.rejection.as_deref(), Some("split b"));
}

#[test]
fn qa_fail_resumes_same_session() {
    let mut h = Harness::new(policy(true));
    let impls = h.run_to_impl(two_slices());
    h.finish(impls[0].0, ok());
    let qa = h.finish(impls[1].0, ok());
    let s1 = h.session_of(1);
    h.finish(qa[0].0, qa_fail(&[1]));
    let rework = h.finish(qa[1].0, ok());
    assert_eq!(h.m.phase, Phase::Impl);
    assert_eq!(h.m.round, 1);
    assert_eq!(rework.len(), 1);
    assert_eq!(
        (rework[0].1, rework[0].2, rework[0].3),
        (Role::Impl, Some(1), Some(s1))
    );
    // Rework done -> QA again in round 1 -> pass -> Done.
    let qa2 = h.finish(rework[0].0, ok());
    assert_eq!(roles(&qa2), [Role::QaVerify, Role::QaReview]);
    h.finish(qa2[0].0, ok());
    h.finish(qa2[1].0, ok());
    assert_eq!(h.m.phase, Phase::Done);
    assert_eq!(h.m.round, 1);
}

#[test]
fn qa_failed_without_slices_reworks_all() {
    let mut h = Harness::new(policy(false));
    let impls = h.run_to_impl(two_slices());
    h.finish(impls[0].0, ok());
    let qa = h.finish(impls[1].0, ok());
    h.finish(qa[0].0, WorkerResult::failed("bad result"));
    let rework = h.finish(qa[1].0, ok());
    assert_eq!(
        rework.iter().map(|s| s.2).collect::<Vec<_>>(),
        [Some(0), Some(1)]
    );
}

#[test]
fn qa_index_out_of_range_reworks_all() {
    // A 1-based `[1]` on a one-slice plan used to be dropped, so QA failed yet the
    // mission ended Done.
    let mut h = Harness::new(policy(false));
    let impls = h.run_to_impl(vec![slice("a", &["a.rs"], &[])]);
    let qa = h.finish(impls[0].0, ok());
    h.finish(qa[0].0, qa_fail(&[1]));
    let rework = h.finish(qa[1].0, ok());
    assert_eq!((h.m.phase, h.m.round), (Phase::Impl, 1));
    assert_eq!(rework.iter().map(|s| s.2).collect::<Vec<_>>(), [Some(0)]);
    // One valid index plus one bad one: the bad index still reworks everything.
    let mut h = Harness::new(policy(false));
    let impls = h.run_to_impl(two_slices());
    h.finish(impls[0].0, ok());
    let qa = h.finish(impls[1].0, ok());
    h.finish(qa[0].0, qa_fail(&[0, 7]));
    let rework = h.finish(qa[1].0, ok());
    assert_eq!(rework.len(), 2);
}

#[test]
fn max_rounds_blocks() {
    let mut h = Harness::new(policy(false));
    let impls = h.run_to_impl(vec![slice("a", &["a.rs"], &[])]);
    let mut qa = h.finish(impls[0].0, ok());
    for failure in 1..=4u8 {
        h.finish(qa[1].0, ok());
        let rework = h.finish(qa[0].0, qa_fail(&[0]));
        if failure <= 3 {
            assert_eq!((h.m.phase, h.m.round), (Phase::Impl, failure));
            qa = h.finish(rework[0].0, ok());
        } else {
            assert!(rework.is_empty());
        }
    }
    assert_eq!(h.m.phase, Phase::Blocked);
}

#[test]
fn blocked_result_blocks() {
    let mut h = Harness::new(policy(false));
    let impls = h.run_to_impl(two_slices());
    h.finish(
        impls[0].0,
        WorkerResult {
            status: ResultStatus::Blocked,
            ..ok()
        },
    );
    assert_eq!(h.m.phase, Phase::Blocked);
}

#[test]
fn respects_max_workers_and_deps() {
    let mut h = Harness::new(policy(false));
    let slices = vec![
        slice("s0", &["0"], &[]),
        slice("s1", &["1"], &[]),
        slice("s2", &["2"], &[]),
        slice("s3", &["3"], &[]),
        slice("s4", &["4"], &[0]),
    ];
    let first = h.run_to_impl(slices);
    let started: Vec<_> = first.iter().map(|s| s.2.unwrap()).collect();
    assert!(started.len() <= 4);
    assert!(!started.contains(&4));
    // slice1 done: one worker free but slice4 still waits for slice0.
    let t1 = first.iter().find(|s| s.2 == Some(1)).unwrap().0;
    assert!(h.finish(t1, ok()).is_empty());
    let t0 = first.iter().find(|s| s.2 == Some(0)).unwrap().0;
    let next = h.finish(t0, ok());
    assert_eq!(next.iter().map(|s| s.2).collect::<Vec<_>>(), [Some(4)]);
}

#[test]
fn overlapping_files_merge() {
    let mut s = vec![
        slice("a", &["x.rs"], &[]),
        slice("b", &["y.rs"], &[0]),
        slice("c", &["z.rs", "x.rs"], &[]),
        slice("d", &["w.rs"], &[2]),
    ];
    normalize_slices(&mut s).unwrap();
    assert_eq!(s.len(), 3);
    assert_eq!(&*s[0].name, "a+c");
    let files: SmallVec<[Box<str>; 4]> = smallvec!["x.rs".into(), "z.rs".into()];
    assert_eq!(s[0].files, files);
    assert_eq!(s[1].deps.as_slice(), [0]);
    assert_eq!(s[2].deps.as_slice(), [0]);
}

#[test]
fn cycle_returns_to_plan() {
    let mut h = Harness::new(policy(true));
    let p = h.apply(Input::Start);
    let again = h.finish(
        p[0].0,
        plan(vec![slice("a", &["a"], &[1]), slice("b", &["b"], &[0])]),
    );
    assert_eq!(h.m.phase, Phase::Plan);
    assert!(!h.need_approval());
    assert_eq!(roles(&again), [Role::Planner]);
}

#[test]
fn empty_plan_replans_then_blocks() {
    let mut h = Harness::new(policy(true));
    let mut p = h.apply(Input::Start);
    for _ in 0..3 {
        p = h.finish(p[0].0, plan(vec![]));
        assert_eq!((h.m.phase, roles(&p)), (Phase::Plan, vec![Role::Planner]));
    }
    // A replan per allowed round (`max_rounds` = 3), then the mission stops asking.
    assert!(h.finish(p[0].0, plan(vec![])).is_empty());
    assert_eq!(h.m.phase, Phase::Blocked);
}

#[test]
fn retry_reruns_blocked_phase() {
    let mut h = Harness::new(policy(false));
    let impls = h.run_to_impl(two_slices());
    let blocked = WorkerResult {
        status: ResultStatus::Blocked,
        ..ok()
    };
    h.finish(impls[0].0, blocked.clone());
    h.finish(impls[1].0, blocked);
    assert_eq!(h.m.phase, Phase::Blocked);
    let recon = h.m.tasks.iter().find(|t| t.role == Role::Recon).unwrap().id;
    assert!(
        h.m.check_retry(recon).is_err(),
        "done tasks are not retried"
    );
    // Retrying one slice reruns every blocked slice of the phase, so Impl can complete.
    let again = h.apply(Input::Retry(impls[0].0));
    assert_eq!(h.m.phase, Phase::Impl);
    assert_eq!(
        again.iter().map(|s| s.2).collect::<Vec<_>>(),
        [Some(0), Some(1)]
    );
    assert!(h.m.check_retry(impls[0].0).is_err(), "superseded attempt");
    // A late result of a superseded attempt changes nothing.
    h.finish(impls[0].0, ok());
    assert!(h.out.is_empty());
    h.finish(again[0].0, ok());
    let qa = h.finish(again[1].0, ok());
    assert_eq!(roles(&qa), [Role::QaVerify, Role::QaReview]);
    // In a running phase a stuck attempt is retried on its own.
    let mut h = Harness::new(policy(false));
    let impls = h.run_to_impl(vec![slice("a", &["a.rs"], &[])]);
    let qa = h.finish(impls[0].0, ok());
    h.finish(qa[0].0, qa_fail(&[0]));
    h.finish(qa[1].0, ok());
    let stalled = h.m.tasks.last().unwrap().id;
    assert_eq!(h.m.phase, Phase::Impl);
    h.m.apply_event(&Event::TaskStalled {
        task: stalled,
        reason: None,
    });
    let again = h.apply(Input::Retry(stalled));
    assert_eq!(again.iter().map(|s| s.2).collect::<Vec<_>>(), [Some(0)]);
    assert_eq!(h.m.task(stalled).unwrap().status, TaskStatus::Retried);
}

#[test]
fn crash_retries_once_then_blocks() {
    let mut h = Harness::new(policy(false));
    let impls = h.run_to_impl(two_slices());
    let gone = || "worker exited without result.json".into();
    let again = h.apply(Input::Crashed(impls[0].0, gone()));
    assert_eq!(again.iter().map(|s| s.2).collect::<Vec<_>>(), [Some(0)]);
    assert_eq!(h.m.phase, Phase::Impl, "the other slice keeps running");
    let first = h.m.task(impls[0].0).unwrap();
    assert_eq!(first.status, TaskStatus::Retried);
    assert!(first.reason.is_some());
    // The retry crashing too blocks it, with the reason as its result.
    assert!(h.apply(Input::Crashed(again[0].0, gone())).is_empty());
    let second = h.m.task(again[0].0).unwrap();
    assert_eq!(second.status, TaskStatus::Blocked);
    assert_eq!(&*second.result.as_ref().unwrap().summary, &*gone());
    assert_eq!(h.m.phase, Phase::Blocked);
    // A manual retry starts a new line: its crash is retried once again.
    let manual = h.apply(Input::Retry(again[0].0));
    let auto = h.apply(Input::Crashed(manual[0].0, gone()));
    assert_eq!(auto.len(), 1);
}

#[test]
fn duplicate_result_ignored() {
    let mut h = Harness::new(policy(false));
    let impls = h.run_to_impl(two_slices());
    h.finish(impls[0].0, ok());
    h.finish(impls[0].0, ok());
    assert_eq!(h.m.phase, Phase::Impl);
    assert!(h.out.is_empty());
}

#[test]
fn cancel_blocks_and_ignores_later_results() {
    let mut h = Harness::new(policy(false));
    let impls = h.run_to_impl(two_slices());
    h.apply(Input::Cancel);
    assert!(h.m.cancelled);
    assert_eq!(h.m.phase, Phase::Blocked);
    assert_eq!(h.m.task(impls[0].0).unwrap().status, TaskStatus::Blocked);
    // A stopped worker's late result is not recorded at all.
    h.finish(impls[0].0, ok());
    assert!(h.out.is_empty());
    assert_eq!(h.m.task(impls[0].0).unwrap().status, TaskStatus::Blocked);
    assert!(h.m.check_retry(impls[1].0).is_err());
}

/// The Orca terminal handle is rebuilt from the log, so answer/cancel reach the tab after a
/// daemon restart.
#[test]
fn replay_keeps_backend_handle() {
    let mut h = Harness::new(policy(true));
    let p = h.apply(Input::Start);
    h.m.apply_event(&Event::TaskStarted {
        task: p[0].0,
        session: SessionId(9),
        backend: BackendKind::Orca,
        handle: Some("term-7".into()),
    });
    let t = h.m.task(p[0].0).unwrap();
    assert_eq!(
        (t.session, t.handle.as_deref()),
        (Some(SessionId(9)), Some("term-7"))
    );
}

#[test]
fn markdown_todos_stay_in_steps_and_ignore_code() {
    let markdown = "# Plan\n1. Intro\n## Steps\n- [ ] Implement a\n1. Verify b\n\
        ### Details\n```md\n- [ ] code sample\n```\n- [x] Publish\n\
        ## Notes\n- [ ] Other\n";
    let todos = dbot_core::Todo::checklist(markdown, false);
    assert_eq!(
        todos
            .iter()
            .map(|t| (t.id, &*t.text, t.done))
            .collect::<Vec<_>>(),
        [
            (1, "Implement a", false),
            (2, "Verify b", false),
            (3, "Publish", false)
        ]
    );
    assert_eq!(dbot_core::Todo::checklist("- [ ] Solo task", true)[0].id, 1);
    assert!(dbot_core::Todo::checklist("- [ ] Not a plan step", false).is_empty());
}

#[test]
fn parsed_todos_follow_tasks_and_worker_reports() {
    let mut h = Harness::new(policy(true));
    let planner = h.apply(Input::Start)[0].0;
    h.finish(
        planner,
        WorkerResult {
            summary: "## Steps\n- [ ] a\n2. Document behaviour".into(),
            ..plan(vec![slice("a", &[], &[])])
        },
    );
    assert_eq!(h.m.todos.len(), 2);
    let recon = h.apply(Input::Approve)[0].0;
    let implementation = h.finish(recon, ok())[0].0;
    assert_eq!(h.m.todos[0].task, Some(implementation));
    assert!(!h.m.todos[0].done);
    h.finish(
        implementation,
        WorkerResult {
            todos_done: vec![2, 99],
            status: ResultStatus::Blocked,
            ..ok()
        },
    );
    assert!(!h.m.todos[0].done);
    assert!(h.m.todos[1].done);
    let retry = h.apply(Input::Retry(implementation))[0].0;
    assert_eq!(h.m.todos[0].task, Some(retry));
    h.finish(retry, ok());
    assert!(h.m.todos.iter().all(|t| t.done));
    assert!(h.out.iter().any(|e| matches!(e, Effect::Emit(Event::TodosChanged { todos, .. }) if todos.iter().all(|t| t.done))));
}

#[test]
fn fallback_todos_reopen_only_the_slice_qa_rejected() {
    let mut h = Harness::new(policy(true));
    let impls = h.run_to_impl(two_slices());
    let states = |m: &Mission| m.todos.iter().map(|t| t.done).collect::<Vec<_>>();
    assert_eq!(states(&h.m), [true, true, true, false, false, false]);
    h.finish(impls[0].0, ok());
    let qa = h.finish(impls[1].0, ok());
    assert_eq!(states(&h.m), [true, true, true, true, true, false]);
    let mut rework = Vec::new();
    for (task, role, _, _) in qa {
        rework.extend(h.finish(
            task,
            if role == Role::QaVerify {
                qa_fail(&[1])
            } else {
                ok()
            },
        ));
    }
    assert_eq!(states(&h.m), [true, true, true, true, false, false]);
    assert_eq!(h.m.todos[4].task, Some(rework[0].0));
    for (task, _, _, _) in h.finish(rework[0].0, ok()) {
        h.finish(task, ok());
    }
    assert!(states(&h.m).into_iter().all(|done| done));
}

#[test]
fn legacy_events_rebuild_todos_then_replay_manual_changes() {
    let m = MissionId(1);
    let mut mission = Mission::new(m, policy(true));
    let mut h = Harness::new(policy(true));
    let planner = h.apply(Input::Start)[0].0;
    for event in h.out.iter().filter_map(|e| match e {
        Effect::Emit(ev) if !matches!(ev, Event::TodosChanged { .. }) => Some(ev),
        _ => None,
    }) {
        mission.apply_event(event);
    }
    let result = plan(two_slices());
    mission.apply_event(&Event::TaskFinished {
        task: planner,
        result,
    });
    assert_eq!(mission.todos.len(), 6);
    assert!(mission.todos[0].done);
    let mut todos = mission.todos.clone();
    todos[0].done = false;
    let event = Event::TodosChanged { mission: m, todos };
    mission.apply_event(&serde_json::from_str(&serde_json::to_string(&event).unwrap()).unwrap());
    assert!(!mission.todos[0].done);
}
