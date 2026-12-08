use serde::{Deserialize, Serialize};

use crate::{BackendKind, MissionId, Phase, Role, SessionId, TaskId, WorkerResult};

/// Append-only mission log entry. Replaying a mission's events rebuilds its state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum Event {
    MissionCreated {
        id: MissionId,
        title: Box<str>,
        cwd: Box<str>,
        isolate: bool,
    },
    PhaseEntered {
        mission: MissionId,
        phase: Phase,
        round: u8,
    },
    TaskQueued {
        task: TaskId,
        mission: MissionId,
        role: Role,
        slice: Option<u16>,
    },
    TaskStarted {
        task: TaskId,
        session: SessionId,
        backend: BackendKind,
    },
    TaskFinished {
        task: TaskId,
        result: WorkerResult,
    },
    /// Task exceeded its time limit. Not killed; a late result is still accepted.
    TaskStalled {
        task: TaskId,
    },
    AskRaised {
        task: TaskId,
        question: Box<str>,
    },
    Answered {
        task: TaskId,
    },
    Approved {
        mission: MissionId,
    },
    Cancelled {
        mission: MissionId,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BackendKind, MissionId, Phase, ResultStatus, Role, SessionId, Slice, TaskId};
    use smallvec::smallvec;

    fn full_result() -> WorkerResult {
        WorkerResult {
            status: ResultStatus::Failed,
            summary: "s".into(),
            files_changed: vec!["a.rs".into()],
            verification: "v".into(),
            blockers: vec!["b".into()],
            slices: Some(vec![Slice {
                name: "x".into(),
                files: smallvec!["x.rs".into()],
                deps: smallvec![0],
            }]),
            ui_change: true,
            failed_slices: smallvec![1],
        }
    }

    #[test]
    fn event_roundtrip() {
        let m = MissionId(1);
        let t = TaskId::new(m, 3);
        let all = [
            Event::MissionCreated {
                id: m,
                title: "t".into(),
                cwd: "/tmp".into(),
                isolate: true,
            },
            Event::PhaseEntered {
                mission: m,
                phase: Phase::PlanReview,
                round: 2,
            },
            Event::TaskQueued {
                task: t,
                mission: m,
                role: Role::QaVerify,
                slice: Some(1),
            },
            Event::TaskStarted {
                task: t,
                session: SessionId(7),
                backend: BackendKind::Orca,
            },
            Event::TaskFinished {
                task: t,
                result: full_result(),
            },
            Event::TaskStalled { task: t },
            Event::AskRaised {
                task: t,
                question: "q?".into(),
            },
            Event::Answered { task: t },
            Event::Approved { mission: m },
            Event::Cancelled { mission: m },
        ];
        for ev in all {
            let s = serde_json::to_string(&ev).unwrap();
            assert_eq!(serde_json::from_str::<Event>(&s).unwrap(), ev, "{s}");
        }
    }

    #[test]
    fn minimal_result_uses_defaults() {
        let r: WorkerResult =
            serde_json::from_str(r#"{"status":"done","summary":"s","verification":"v"}"#).unwrap();
        assert_eq!(r.status, ResultStatus::Done);
        assert!(r.files_changed.is_empty() && r.blockers.is_empty());
        assert!(r.slices.is_none() && !r.ui_change && r.failed_slices.is_empty());
    }

    #[test]
    fn task_id_packs_mission_and_index() {
        let t = TaskId::new(MissionId(5), 9);
        assert_eq!((t.mission(), t.index()), (MissionId(5), 9));
    }
}
