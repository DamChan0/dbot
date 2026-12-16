use serde::{Deserialize, Serialize};

use crate::{
    BackendKind, MissionId, MissionKind, Phase, Role, SessionId, Solo, TaskId, UsageLimit,
    WorkerResult, WsId,
};

/// Append-only mission log entry. Replaying a mission's events rebuilds its state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum Event {
    /// Logs written before `isolate` was dropped, or before workspaces, still parse:
    /// unknown fields are ignored and `workspace` defaults to none.
    MissionCreated {
        id: MissionId,
        title: Box<str>,
        cwd: Box<str>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<WsId>,
        #[serde(default)]
        kind: MissionKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        solo: Option<Box<Solo>>,
        /// The agent session (`DBOT_ORIGIN_SESSION`) that started this mission or run.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<Box<str>>,
        /// MCP servers and skills the mission's workers opted into (`--mcp`, `--skill`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        mcp: Vec<Box<str>>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        skills: Vec<Box<str>>,
        /// Agent and model for the review roles only (`--review-agent`, `--review-model`);
        /// older logs have none. `review_model` is only set with `review_agent`, and empty
        /// means the agent's default model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        review_agent: Option<Box<str>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        review_model: Option<Box<str>>,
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
        /// Backend terminal handle (Orca), so a restarted engine can still reach it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handle: Option<Box<str>>,
    },
    TaskFinished {
        task: TaskId,
        result: WorkerResult,
    },
    /// Task over its time limit or idle after a nudge (`reason`). Not killed; a late
    /// result is still accepted.
    TaskStalled {
        task: TaskId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<Box<str>>,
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
    /// Plan sent back to the planner; `reason` goes into its next prompt.
    PlanRejected {
        mission: MissionId,
        reason: Box<str>,
    },
    TodosChanged {
        mission: MissionId,
        #[serde(default)]
        todos: Vec<crate::Todo>,
    },
    /// The task is superseded by a new attempt (`dbot retry`, or the engine after the
    /// worker crashed: `reason`).
    TaskRetried {
        task: TaskId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<Box<str>>,
    },
    /// The finished mission moved to history (`dbot remove`, or the engine's limit on
    /// finished missions). `finished` is when it finished, unix ms.
    Archived {
        mission: MissionId,
        finished: u64,
    },
    /// The worker hit its provider's usage or rate limit. Recorded just before the task
    /// is blocked; `limit` lists alternatives with headroom.
    UsageLimit {
        task: TaskId,
        limit: Box<UsageLimit>,
    },
    /// The mission uses `agent`/`model` for every task it starts from now on (a solo run:
    /// for its next attempt). `task` is the retried task that asked for it, none when
    /// chosen at creation.
    ModelSwitched {
        mission: MissionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<TaskId>,
        agent: Box<str>,
        /// Empty = the agent's default model.
        model: Box<str>,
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
            files: vec!["screen.png".into()],
            verification: "v".into(),
            blockers: vec!["b".into()],
            slices: Some(vec![Slice {
                name: "x".into(),
                files: smallvec!["x.rs".into()],
                deps: smallvec![0],
            }]),
            ui_change: true,
            failed_slices: smallvec![1],
            todos_done: vec![2],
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
                workspace: Some(crate::WsId(2)),
                kind: MissionKind::Full,
                solo: None,
                origin: Some("omp-1".into()),
                mcp: vec!["blender".into()],
                skills: vec!["dbot".into()],
                review_agent: Some("omp".into()),
                review_model: Some("m".into()),
            },
            Event::MissionCreated {
                id: m,
                title: "t".into(),
                cwd: "/tmp".into(),
                workspace: None,
                kind: MissionKind::Solo,
                solo: Some(Box::new(Solo {
                    agent: "omp".into(),
                    model: "".into(),
                    worker: Some("dev".into()),
                    after: vec![MissionId(0)],
                    qa: false,
                    files: Vec::new(),
                    mcp: vec!["hermes".into()],
                    skills: Vec::new(),
                })),
                origin: None,
                mcp: Vec::new(),
                skills: Vec::new(),
                review_agent: None,
                review_model: None,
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
                handle: Some("term-1".into()),
            },
            Event::TaskFinished {
                task: t,
                result: full_result(),
            },
            Event::TaskStalled {
                task: t,
                reason: Some("idle 20m".into()),
            },
            Event::TaskStalled {
                task: t,
                reason: None,
            },
            Event::AskRaised {
                task: t,
                question: "q?".into(),
            },
            Event::Answered { task: t },
            Event::Approved { mission: m },
            Event::Cancelled { mission: m },
            Event::TodosChanged {
                mission: m,
                todos: vec![crate::Todo {
                    id: 1,
                    text: "first".into(),
                    done: true,
                    task: Some(t),
                }],
            },
            Event::PlanRejected {
                mission: m,
                reason: "split b".into(),
            },
            Event::TaskRetried {
                task: t,
                reason: None,
            },
            Event::TaskRetried {
                task: t,
                reason: Some("worker exited without result.json".into()),
            },
            Event::UsageLimit {
                task: t,
                limit: Box::new(UsageLimit {
                    provider: "openai-codex".into(),
                    agent: "omp".into(),
                    model: "".into(),
                    resets: Some("in 3h".into()),
                    line: "x".into(),
                    alternatives: vec![crate::Alternative {
                        agent: "omp".into(),
                        model: "anthropic/claude-sonnet-5-5".into(),
                        provider: "anthropic".into(),
                        used: 12.5,
                        resets_at: Some(1),
                        command: "dbot retry 3 --agent omp".into(),
                    }],
                }),
            },
            Event::ModelSwitched {
                mission: m,
                task: Some(t),
                agent: "omp".into(),
                model: "m".into(),
            },
        ];
        for ev in all {
            let s = serde_json::to_string(&ev).unwrap();
            assert_eq!(serde_json::from_str::<Event>(&s).unwrap(), ev, "{s}");
        }
    }

    /// Logs written before `isolate` was removed, before workspaces and before Orca
    /// handles still replay.
    #[test]
    fn old_logs_still_parse() {
        let old =
            r#"{"ts":1,"t":"MissionCreated","id":1,"title":"t","cwd":"/tmp","isolate":false}"#;
        assert!(matches!(
            serde_json::from_str::<Event>(old).unwrap(),
            Event::MissionCreated {
                workspace: None,
                kind: MissionKind::Full,
                solo: None,
                origin: None,
                mcp,
                skills,
                review_agent: None,
                review_model: None,
                ..
            } if mcp.is_empty() && skills.is_empty()
        ));
        let old_solo = r#"{"t":"MissionCreated","id":1,"title":"t","cwd":"/tmp","kind":"solo","solo":{"agent":"omp","model":"","worker":null,"after":[],"qa":false,"files":[]}}"#;
        assert!(matches!(
            serde_json::from_str::<Event>(old_solo).unwrap(),
            Event::MissionCreated { solo: Some(s), .. } if s.mcp.is_empty() && s.skills.is_empty()
        ));
        let new = r#"{"t":"MissionCreated","id":1,"title":"t","cwd":"/tmp","workspace":"w12"}"#;
        assert!(matches!(
            serde_json::from_str::<Event>(new).unwrap(),
            Event::MissionCreated { workspace: Some(w), .. } if w == crate::WsId(12)
        ));
        assert!(serde_json::from_str::<Event>(&new.replace("w12", "12")).is_err());
        let old = r#"{"t":"TaskStarted","task":259,"session":7,"backend":"pty"}"#;
        assert!(matches!(
            serde_json::from_str::<Event>(old).unwrap(),
            Event::TaskStarted { handle: None, .. }
        ));
    }

    #[test]
    fn minimal_result_uses_defaults() {
        let r: WorkerResult =
            serde_json::from_str(r#"{"status":"done","summary":"s","verification":"v"}"#).unwrap();
        assert_eq!(r.status, ResultStatus::Done);
        assert!(r.files_changed.is_empty() && r.blockers.is_empty());
        assert!(r.files.is_empty());
        assert!(r.slices.is_none() && !r.ui_change && r.failed_slices.is_empty());
        assert!(r.todos_done.is_empty());
    }

    #[test]
    fn task_id_packs_mission_and_index() {
        let t = TaskId::new(MissionId(5), 9);
        assert_eq!((t.mission(), t.index()), (MissionId(5), 9));
    }
}
