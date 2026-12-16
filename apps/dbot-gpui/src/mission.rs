use dbot_core::Todo;
use dbot_core::{
    BackendKind, Event, MissionId, MissionKind, Phase, ResultStatus, Role, SessionId, Slice,
    TaskId, TaskStatus, WorkerResult, WsId,
};
use gpui::SharedString;
use serde::Deserialize;

#[derive(Deserialize)]
pub struct MissionView {
    pub id: MissionId,
    pub workspace: Option<WsId>,
    pub kind: MissionKind,
    pub title: SharedString,
    pub cwd: Box<str>,
    pub phase: Phase,
    pub round: u8,
    pub cancelled: bool,
    pub slices: Vec<Slice>,
    pub ui_change: bool,
    pub tasks: Vec<TaskView>,
    #[serde(default)]
    pub todos: Vec<Todo>,
    #[serde(default)]
    pub finished: Option<u64>,
    /// Id of the dbot-mode agent session that started this mission.
    #[serde(default)]
    pub origin: Option<Box<str>>,
}

#[derive(Deserialize)]
pub struct TaskView {
    pub id: TaskId,
    pub role: Role,
    pub slice: Option<u16>,
    pub round: u8,
    pub status: TaskStatus,
    pub session: Option<SessionId>,
    pub backend: Option<BackendKind>,
    pub terminal: Option<Box<str>>,
    pub reason: Option<Box<str>>,
    pub ask: Option<Box<str>>,
    pub result: Option<WorkerResult>,
    #[serde(default)]
    pub usage_limit: Option<dbot_core::UsageLimit>,
}

#[derive(Deserialize)]
pub struct MissionEvent {
    pub mission: MissionId,
    pub event: Event,
    pub slices: Option<Vec<Slice>>,
    pub ui_change: Option<bool>,
}

/// `missions` is the active list; `Archived` moves a mission to the front of `history`.
pub fn apply(
    missions: &mut Vec<MissionView>,
    history: &mut Vec<MissionView>,
    update: MissionEvent,
) -> bool {
    let MissionEvent {
        mission,
        event,
        slices,
        ui_change,
    } = update;
    if let Event::MissionCreated {
        id,
        title,
        cwd,
        workspace,
        kind,
        origin,
        ..
    } = event
    {
        missions.push(MissionView {
            id,
            workspace,
            kind,
            title: std::sync::Arc::<str>::from(title).into(),
            cwd,
            phase: if kind == MissionKind::Solo {
                Phase::Impl
            } else {
                Phase::Plan
            },
            round: 0,
            todos: Vec::new(),
            cancelled: false,
            slices: Vec::new(),
            ui_change: false,
            tasks: Vec::new(),
            finished: None,
            origin,
        });
        return true;
    }
    if let Event::Archived { finished, .. } = event {
        let Some(i) = missions.iter().position(|m| m.id == mission) else {
            return false;
        };
        let mut m = missions.remove(i);
        m.finished = Some(finished);
        history.insert(0, m);
        history.truncate(crate::engine::MISSION_HISTORY_LIMIT);
        return true;
    }
    let Some(m) = missions.iter_mut().find(|m| m.id == mission) else {
        return false;
    };
    match event {
        Event::TodosChanged { todos, .. } => m.todos = todos,
        Event::PhaseEntered { phase, round, .. } => {
            m.phase = phase;
            m.round = round;
            if let Some(slices) = slices {
                m.slices = slices;
            }
            if let Some(ui_change) = ui_change {
                m.ui_change = ui_change;
            }
        }
        Event::TaskQueued {
            task, role, slice, ..
        } => m.tasks.push(TaskView {
            id: task,
            role,
            slice,
            round: m.round,
            status: TaskStatus::Queued,
            session: None,
            backend: None,
            terminal: None,
            reason: None,
            ask: None,
            result: None,
            usage_limit: None,
        }),
        Event::Cancelled { .. } => {
            m.cancelled = true;
            m.phase = Phase::Blocked;
            for t in &mut m.tasks {
                if !t.status.is_finished() {
                    t.status = TaskStatus::Blocked;
                    t.ask = None;
                }
            }
        }
        Event::TaskStarted {
            task,
            session,
            backend,
            handle,
        } => {
            if let Some(t) = m.task_mut(task) {
                t.status = TaskStatus::Running;
                t.session = Some(session);
                t.backend = Some(backend);
                t.terminal = handle.filter(|_| backend == BackendKind::Herdr);
            }
        }
        Event::TaskFinished { task, result } => {
            if let Some(t) = m.task_mut(task) {
                t.status = match result.status {
                    ResultStatus::Done => TaskStatus::Done,
                    ResultStatus::Failed => TaskStatus::Failed,
                    ResultStatus::Blocked => TaskStatus::Blocked,
                };
                t.result = Some(result);
                t.ask = None;
            }
        }
        Event::TaskStalled { task, reason } => {
            if let Some(t) = m.task_mut(task)
                && !t.status.is_finished()
            {
                t.status = TaskStatus::Stalled;
                t.reason = reason;
            }
        }
        Event::TaskRetried { task, reason } => {
            if let Some(t) = m.task_mut(task) {
                t.status = TaskStatus::Retried;
                t.reason = reason;
                t.ask = None;
                t.usage_limit = None;
            }
        }
        Event::UsageLimit { task, limit } => {
            if let Some(t) = m.task_mut(task) {
                t.usage_limit = Some(*limit);
            }
        }
        Event::AskRaised { task, question } => {
            if let Some(t) = m.task_mut(task) {
                t.ask = Some(question);
            }
        }
        Event::Answered { task } => {
            if let Some(t) = m.task_mut(task) {
                t.ask = None;
            }
        }
        _ => return false,
    }
    true
}

impl MissionView {
    fn task_mut(&mut self, id: TaskId) -> Option<&mut TaskView> {
        self.tasks.iter_mut().find(|t| t.id == id)
    }

    pub fn task_label(&self, t: &TaskView) -> String {
        let role = match t.role {
            Role::Planner => "계획",
            Role::Recon => "조사",
            Role::Impl => "구현",
            Role::QaVerify => "테스트",
            Role::QaReview => "리뷰",
            Role::QaUi => "UI 확인",
        };
        match t.slice.and_then(|i| self.slices.get(usize::from(i))) {
            Some(slice) => format!("{role} {}", slice.name),
            None => role.to_owned(),
        }
    }

    /// Done, failed or cancelled; a blocked mission is not finished since it can be retried.
    pub fn is_finished(&self) -> bool {
        self.cancelled || matches!(self.phase, Phase::Done | Phase::Failed)
    }
}

pub fn status_label(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Queued => "대기",
        TaskStatus::Running => "실행 중",
        TaskStatus::Done => "완료",
        TaskStatus::Failed => "실패",
        TaskStatus::Blocked => "막힘",
        TaskStatus::Stalled => "멈춤",
        TaskStatus::Retried => "재시도됨",
    }
}

/// Drops a permanently deleted mission from the history list.
pub fn delete(history: &mut Vec<MissionView>, id: MissionId) -> bool {
    let before = history.len();
    history.retain(|m| m.id != id);
    history.len() != before
}

/// Relative age such as `3분 전`.
pub fn age_label(now_ms: u64, then_ms: u64) -> String {
    let secs = now_ms.saturating_sub(then_ms) / 1000;
    match secs {
        0..60 => "방금 전".to_owned(),
        60..3600 => format!("{}분 전", secs / 60),
        3600..86400 => format!("{}시간 전", secs / 3600),
        _ => format!("{}일 전", secs / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_result_clears_stalled_worker_question() {
        let mission = MissionId(2);
        let task = TaskId::new(mission, 0);
        let mut view = Vec::new();
        for event in [
            Event::MissionCreated {
                id: mission,
                title: "m".into(),
                cwd: "/tmp".into(),
                workspace: Some(WsId(5)),
                kind: MissionKind::Full,
                solo: None,
                origin: None,
                mcp: Vec::new(),
                skills: Vec::new(),
                review_agent: None,
                review_model: None,
            },
            Event::TaskQueued {
                task,
                mission,
                role: Role::Planner,
                slice: None,
            },
            Event::TaskStarted {
                task,
                session: SessionId(4),
                backend: BackendKind::Pty,
                handle: None,
            },
            Event::AskRaised {
                task,
                question: "what?".into(),
            },
            Event::TaskStalled {
                task,
                reason: Some("worker timed out".into()),
            },
        ] {
            assert!(apply(
                &mut view,
                &mut Vec::new(),
                MissionEvent {
                    mission,
                    event,
                    slices: None,
                    ui_change: None
                }
            ));
        }
        assert_eq!(view[0].tasks[0].status, TaskStatus::Stalled);
        assert_eq!(view[0].tasks[0].reason.as_deref(), Some("worker timed out"));
        assert_eq!(view[0].tasks[0].ask.as_deref(), Some("what?"));
        let event = serde_json::from_str(r#"{"t":"TaskFinished","task":131072,"result":{"status":"done","summary":"late answer"}}"#).unwrap();
        assert!(apply(
            &mut view,
            &mut Vec::new(),
            MissionEvent {
                mission,
                event,
                slices: None,
                ui_change: None
            }
        ));
        let worker = &view[0].tasks[0];
        assert_eq!(worker.status, TaskStatus::Done);
        assert!(worker.ask.is_none());
        assert_eq!(
            worker.result.as_ref().unwrap().summary.as_ref(),
            "late answer"
        );
    }

    fn event(mission: u32, event: Event) -> MissionEvent {
        MissionEvent {
            mission: MissionId(mission),
            event,
            slices: None,
            ui_change: None,
        }
    }

    fn create(missions: &mut Vec<MissionView>, history: &mut Vec<MissionView>, id: u32) {
        let created = Event::MissionCreated {
            id: MissionId(id),
            title: "m".into(),
            cwd: "/tmp".into(),
            workspace: None,
            kind: MissionKind::Solo,
            solo: None,
            origin: None,
            mcp: Vec::new(),
            skills: Vec::new(),
            review_agent: None,
            review_model: None,
        };
        assert!(apply(missions, history, event(id, created)));
    }

    #[test]
    fn archived_moves_mission_to_front_of_limited_history() {
        let (mut missions, mut history) = (Vec::new(), Vec::new());
        for id in 0..=crate::engine::MISSION_HISTORY_LIMIT as u32 + 1 {
            create(&mut missions, &mut history, id);
        }
        for id in 0..=crate::engine::MISSION_HISTORY_LIMIT as u32 {
            let archived = Event::Archived {
                mission: MissionId(id),
                finished: 1000 + u64::from(id),
            };
            assert!(apply(&mut missions, &mut history, event(id, archived)));
        }
        assert_eq!(missions.len(), 1);
        assert_eq!(
            missions[0].id.0,
            crate::engine::MISSION_HISTORY_LIMIT as u32 + 1
        );
        assert_eq!(history.len(), crate::engine::MISSION_HISTORY_LIMIT);
        assert_eq!(history[0].id.0, crate::engine::MISSION_HISTORY_LIMIT as u32);
        assert_eq!(
            history[0].finished,
            Some(1000 + crate::engine::MISSION_HISTORY_LIMIT as u64)
        );
        assert_eq!(history.last().unwrap().id, MissionId(1));
        let again = Event::Archived {
            mission: MissionId(0),
            finished: 5,
        };
        assert!(!apply(&mut missions, &mut history, event(0, again)));
    }

    #[test]
    fn mission_deleted_drops_history_entry() {
        let (mut missions, mut history) = (Vec::new(), Vec::new());
        for id in 0..2 {
            create(&mut missions, &mut history, id);
            let archived = Event::Archived {
                mission: MissionId(id),
                finished: 1,
            };
            assert!(apply(&mut missions, &mut history, event(id, archived)));
        }
        let crate::engine::Notice::MissionDeleted { id } =
            serde_json::from_str(r#"{"t":"MissionDeleted","id":0}"#).unwrap()
        else {
            panic!("not a MissionDeleted notice");
        };
        assert!(delete(&mut history, id));
        assert!(!delete(&mut history, id));
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].id, MissionId(1));
    }

    #[test]
    fn age_labels() {
        assert_eq!(age_label(10_000, 9_000), "방금 전");
        assert_eq!(age_label(0, 5_000), "방금 전");
        assert_eq!(age_label(180_000, 0), "3분 전");
        assert_eq!(age_label(2 * 3_600_000 + 5, 0), "2시간 전");
        assert_eq!(age_label(5 * 86_400_000, 0), "5일 전");
    }
}
