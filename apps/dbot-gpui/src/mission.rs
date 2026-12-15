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
}

#[derive(Deserialize)]
pub struct MissionEvent {
    pub mission: MissionId,
    pub event: Event,
    pub slices: Option<Vec<Slice>>,
    pub ui_change: Option<bool>,
}

pub fn apply(missions: &mut Vec<MissionView>, update: MissionEvent) -> bool {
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
        });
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
}
