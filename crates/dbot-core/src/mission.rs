//! Phase state machine (spec §5). `apply` turns an input into events + effects; every
//! state change goes through `apply_event`, so replaying the log rebuilds the same state.

use serde::Serialize;
use smallvec::SmallVec;

use crate::sched::{normalize_slices, ready};
use crate::{
    BackendKind, Event, MissionId, MissionKind, Phase, ResultStatus, Role, SessionId, Slice, Solo,
    TaskId, TaskStatus, UsageLimit, WorkerResult, WsId,
};

#[path = "todos.rs"]
mod todos;
pub use todos::Todo;

#[derive(Clone, Copy, Debug)]
pub struct Policy {
    pub max_workers: u8,
    pub max_rounds: u8,
    pub plan_approval: bool,
}

#[derive(Debug)]
pub enum Input {
    Start,
    Approve,
    /// Plan rejected, with the reviewer's reason for the planner (may be empty).
    Reject(Box<str>),
    TaskFinished(TaskId, WorkerResult),
    Cancel,
    /// Run a failed, blocked or stuck task again (see `Mission::check_retry`).
    Retry(TaskId),
    /// The worker is gone without a result: retried once with `reason`, then blocked.
    Crashed(TaskId, Box<str>),
}

#[derive(Debug, PartialEq)]
pub enum Effect {
    /// Start the task's worker; `resume` = reuse that session (QA rework keeps context).
    Spawn {
        task: TaskId,
        role: Role,
        slice: Option<u16>,
        resume: Option<SessionId>,
    },
    /// Persist + broadcast. Already applied to the mission.
    Emit(Event),
    NeedApproval,
}

#[derive(Debug, Serialize)]
pub struct TaskInfo {
    pub id: TaskId,
    pub role: Role,
    pub slice: Option<u16>,
    pub round: u8,
    pub status: TaskStatus,
    pub session: Option<SessionId>,
    pub backend: Option<BackendKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ask: Option<Box<str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<WorkerResult>,
    /// Why the engine stalled or retried this attempt (idle, over time, worker crash).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Box<str>>,
    /// Backend terminal handle (Orca, herdr), restored into the backend after a restart.
    #[serde(skip)]
    pub handle: Option<Box<str>>,
    /// herdr-core terminal name (`hc attach <it>`); null on other backends.
    pub terminal: Option<Box<str>>,
    /// Agent and model this task runs on; none = the configured default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<Box<str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Box<str>>,
    /// Set while the task is blocked on a usage limit: what to retry with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_limit: Option<Box<UsageLimit>>,
}

#[derive(Debug, Serialize)]
pub struct Mission {
    pub id: MissionId,
    pub title: Box<str>,
    pub cwd: Box<str>,
    pub workspace: Option<WsId>,
    pub kind: MissionKind,
    #[serde(skip)]
    pub solo: Option<Box<Solo>>,
    /// The agent session that started this mission (`dbot session`), if it came from one.
    pub origin: Option<Box<str>>,
    /// MCP servers and skills opted into by a full mission (a solo run keeps its own on `solo`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<Box<str>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<Box<str>>,
    pub phase: Phase,
    pub round: u8,
    pub cancelled: bool,
    pub slices: Vec<Slice>,
    pub ui_change: bool,
    pub tasks: Vec<TaskInfo>,
    #[serde(default)]
    pub todos: Vec<Todo>,
    #[serde(skip)]
    pipeline_todos: bool,
    #[serde(skip)]
    pub policy: Policy,
    #[serde(skip)]
    slice_done: Vec<bool>,
    #[serde(skip)]
    slice_started: Vec<bool>,
    #[serde(skip)]
    slice_session: Vec<Option<SessionId>>,
    /// Slices QA failed this round; `rework_all` when QA failed without naming any.
    #[serde(skip)]
    rework: SmallVec<[u16; 4]>,
    #[serde(skip)]
    rework_all: bool,
    #[serde(skip)]
    scratch: SmallVec<[u16; 4]>,
    /// Reason given with the last plan rejection.
    #[serde(skip)]
    pub rejection: Option<Box<str>>,
    /// Consecutive plans without usable slices (empty or cyclic).
    #[serde(skip)]
    bad_plans: u8,
    /// Agent and model every task of this mission runs on (`dbot mission create --agent`,
    /// or a switch when retrying a task); none = the configured defaults per role.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<Box<str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Box<str>>,
    /// Agent and model of the review roles only (`dbot mission create --review-agent`);
    /// they win over `agent`/`model`, also after a switch when retrying. Empty model =
    /// the agent's default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_agent: Option<Box<str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_model: Option<Box<str>>,
    /// When the mission finished (unix ms); set by the engine, cleared if it runs again.
    pub finished: Option<u64>,
    /// Moved to history: read-only.
    #[serde(skip)]
    pub archived: bool,
}

impl Mission {
    pub fn new(id: MissionId, policy: Policy) -> Self {
        Mission {
            id,
            title: Box::default(),
            cwd: Box::default(),
            workspace: None,
            kind: MissionKind::Full,
            solo: None,
            origin: None,
            mcp: Vec::new(),
            skills: Vec::new(),
            phase: Phase::Plan,
            round: 0,
            cancelled: false,
            slices: Vec::new(),
            ui_change: false,
            tasks: Vec::new(),
            todos: Vec::new(),
            pipeline_todos: false,
            policy,
            slice_done: Vec::new(),
            slice_started: Vec::new(),
            slice_session: Vec::new(),
            rework: SmallVec::new(),
            rework_all: false,
            scratch: SmallVec::new(),
            rejection: None,
            bad_plans: 0,
            agent: None,
            model: None,
            review_agent: None,
            review_model: None,
            finished: None,
            archived: false,
        }
    }

    /// The agent and model a task of `role` queued now runs on; none = the configured ones.
    fn pick(&self, role: Role) -> (Option<Box<str>>, Option<Box<str>>) {
        match &self.review_agent {
            Some(a) if role.is_review() => (
                Some(a.clone()),
                Some(self.review_model.clone().unwrap_or_default()),
            ),
            _ => (self.agent.clone(), self.model.clone()),
        }
    }

    /// Done, failed or cancelled. A blocked mission is not finished: it can be retried.
    pub fn is_finished(&self) -> bool {
        self.cancelled || matches!(self.phase, Phase::Done | Phase::Failed)
    }

    pub fn task(&self, t: TaskId) -> Option<&TaskInfo> {
        self.tasks.get(t.index()).filter(|x| x.id == t)
    }

    fn task_mut(&mut self, t: TaskId) -> Option<&mut TaskInfo> {
        self.tasks.get_mut(t.index()).filter(|x| x.id == t)
    }

    pub fn apply(&mut self, input: Input, out: &mut Vec<Effect>) {
        match input {
            Input::Start => {
                if self.tasks.is_empty() && !self.cancelled {
                    if self.kind == MissionKind::Solo {
                        self.enter(Phase::Impl, 0, out);
                        self.queue(Role::Impl, None, None, out);
                    } else {
                        self.enter(Phase::Plan, 0, out);
                        self.queue(Role::Planner, None, None, out);
                    }
                }
            }
            Input::Approve => {
                if self.phase == Phase::PlanReview {
                    self.emit(Event::Approved { mission: self.id }, out);
                    self.enter(Phase::Recon, self.round, out);
                    self.queue(Role::Recon, None, None, out);
                }
            }
            Input::Reject(reason) => {
                if self.phase == Phase::PlanReview {
                    let mission = self.id;
                    self.emit(Event::PlanRejected { mission, reason }, out);
                    self.enter(Phase::Plan, self.round, out);
                    self.queue(Role::Planner, None, None, out);
                }
            }
            Input::Cancel => {
                if self.phase != Phase::Done && !self.cancelled {
                    self.emit(Event::Cancelled { mission: self.id }, out);
                }
            }
            Input::TaskFinished(task, result) => self.finish(task, result, out),
            Input::Retry(task) => self.retry(task, None, out),
            Input::Crashed(task, reason) => self.crashed(task, reason, out),
        }
    }

    /// Why `task` cannot run again, if it cannot. Only the latest attempt of a task in
    /// the current round, while its phase is current or the mission is blocked.
    pub fn check_retry(&self, task: TaskId) -> Result<(), &'static str> {
        let t = self.task(task).ok_or("no such task")?;
        if self.cancelled {
            return Err("the mission was cancelled");
        }
        if matches!(t.status, TaskStatus::Done | TaskStatus::Retried) {
            return Err("the task already finished successfully or was retried");
        }
        if t.round != self.round || self.newer_attempt(t) {
            return Err("a newer attempt of this task exists");
        }
        if !matches!(self.phase, Phase::Blocked | Phase::Failed) && self.phase != t.role.phase() {
            return Err("the mission has moved past this task's phase");
        }
        Ok(())
    }

    fn newer_attempt(&self, t: &TaskInfo) -> bool {
        self.tasks[t.id.index() + 1..]
            .iter()
            .any(|x| x.role == t.role && x.slice == t.slice && x.round == t.round)
    }

    /// In a running phase only `task` runs again. A blocked mission re-enters the task's
    /// phase and reruns every unsuccessful latest attempt of it, so the phase can finish.
    fn retry(&mut self, task: TaskId, reason: Option<Box<str>>, out: &mut Vec<Effect>) {
        if self.check_retry(task).is_err() {
            return;
        }
        let phase = self.tasks[task.index()].role.phase();
        let r = self.round;
        let blocked = matches!(self.phase, Phase::Blocked | Phase::Failed);
        let again: SmallVec<[(TaskId, Role, Option<u16>); 4]> = self
            .tasks
            .iter()
            .filter(|t| {
                t.id == task
                    || (blocked
                        && t.round == r
                        && t.role.phase() == phase
                        && matches!(t.status, TaskStatus::Failed | TaskStatus::Blocked)
                        && !self.newer_attempt(t))
            })
            .map(|t| (t.id, t.role, t.slice))
            .collect();
        for &(t, ..) in &again {
            let reason = if t == task { reason.clone() } else { None };
            self.emit(Event::TaskRetried { task: t, reason }, out);
        }
        if blocked {
            self.enter(phase, r, out);
        }
        if phase == Phase::Impl && self.kind == MissionKind::Full {
            self.schedule_impl(out);
        } else {
            for (_, role, slice) in again {
                self.queue(role, slice, None, out);
            }
        }
    }

    /// First crash of an attempt line: a fresh attempt. A crash of that retry (its
    /// predecessor was crash-retried), or one that cannot be retried, blocks the task.
    fn crashed(&mut self, task: TaskId, reason: Box<str>, out: &mut Vec<Effect>) {
        let Some(t) = self.task(task).filter(|t| !t.status.is_finished()) else {
            return;
        };
        let again = self.tasks[..task.index()]
            .iter()
            .rev()
            .find(|x| x.role == t.role && x.slice == t.slice && x.round == t.round)
            .is_some_and(|x| x.status == TaskStatus::Retried && x.reason.is_some());
        if again || self.check_retry(task).is_err() {
            let result = WorkerResult {
                status: ResultStatus::Blocked,
                ..WorkerResult::failed(reason)
            };
            self.finish(task, result, out);
        } else {
            self.retry(task, Some(reason), out);
        }
    }

    fn finish(&mut self, task: TaskId, result: WorkerResult, out: &mut Vec<Effect>) {
        let Some(t) = self.task(task) else { return };
        if t.status.is_finished() {
            return;
        }
        let (role, round) = (t.role, t.round);
        let status = result.status;
        self.emit(Event::TaskFinished { task, result }, out);
        if self.phase.is_terminal() || round != self.round || role.phase() != self.phase {
            return;
        }
        let r = self.round;
        if self.kind == MissionKind::Solo {
            let phase = match status {
                ResultStatus::Blocked => Phase::Blocked,
                ResultStatus::Failed => Phase::Failed,
                ResultStatus::Done
                    if role == Role::Impl && self.solo.as_ref().is_some_and(|s| s.qa) =>
                {
                    Phase::Qa
                }
                ResultStatus::Done => Phase::Done,
            };
            self.enter(phase, r, out);
            if phase == Phase::Qa {
                self.queue(Role::QaVerify, None, None, out);
            }
            return;
        }
        if status == ResultStatus::Blocked || (status == ResultStatus::Failed && !role.is_qa()) {
            self.enter(Phase::Blocked, r, out);
            return;
        }
        match role {
            Role::Planner if self.slices.is_empty() => {
                // Empty or cyclic plan: ask again, a bounded number of times.
                if self.bad_plans > self.policy.max_rounds {
                    self.enter(Phase::Blocked, r, out);
                } else {
                    self.enter(Phase::Plan, r, out);
                    self.queue(Role::Planner, None, None, out);
                }
            }
            Role::Planner if self.policy.plan_approval => {
                self.enter(Phase::PlanReview, r, out);
                out.push(Effect::NeedApproval);
            }
            Role::Planner => {
                self.enter(Phase::Recon, r, out);
                self.queue(Role::Recon, None, None, out);
            }
            Role::Recon => {
                self.enter(Phase::Impl, r, out);
                self.schedule_impl(out);
            }
            Role::Impl if self.slice_done.iter().all(|&d| d) => {
                self.enter(Phase::Qa, r, out);
                self.queue(Role::QaVerify, None, None, out);
                self.queue(Role::QaReview, None, None, out);
                if self.ui_change {
                    self.queue(Role::QaUi, None, None, out);
                }
            }
            Role::Impl => self.schedule_impl(out),
            _ => {
                let qa_pending = self
                    .tasks
                    .iter()
                    .any(|t| t.round == r && t.role.is_qa() && !t.status.is_finished());
                if qa_pending {
                } else if !self.rework_all && self.rework.is_empty() {
                    self.enter(Phase::Done, r, out);
                } else if r >= self.policy.max_rounds {
                    self.enter(Phase::Blocked, r, out);
                } else {
                    self.enter(Phase::Impl, r + 1, out);
                    self.schedule_impl(out);
                }
            }
        }
    }

    fn schedule_impl(&mut self, out: &mut Vec<Effect>) {
        let mut buf = std::mem::take(&mut self.scratch);
        ready(
            &self.slices,
            &self.slice_done,
            &self.slice_started,
            self.policy.max_workers,
            &mut buf,
        );
        for &s in &buf {
            let resume = self.slice_session[s as usize];
            self.queue(Role::Impl, Some(s), resume, out);
        }
        self.scratch = buf;
    }

    fn enter(&mut self, phase: Phase, round: u8, out: &mut Vec<Effect>) {
        let mission = self.id;
        self.emit(
            Event::PhaseEntered {
                mission,
                phase,
                round,
            },
            out,
        );
    }

    fn queue(
        &mut self,
        role: Role,
        slice: Option<u16>,
        resume: Option<SessionId>,
        out: &mut Vec<Effect>,
    ) {
        let task = TaskId::new(self.id, self.tasks.len() as u16);
        let mission = self.id;
        self.emit(
            Event::TaskQueued {
                task,
                mission,
                role,
                slice,
            },
            out,
        );
        out.push(Effect::Spawn {
            task,
            role,
            slice,
            resume,
        });
    }

    fn emit(&mut self, ev: Event, out: &mut Vec<Effect>) {
        let changed = self.apply_event(&ev);
        out.push(Effect::Emit(ev));
        if changed {
            out.push(Effect::Emit(Event::TodosChanged {
                mission: self.id,
                todos: self.todos.clone(),
            }));
        }
    }

    /// Applies one logged event. Used live (via `emit`) and for replay.
    pub fn apply_event(&mut self, ev: &Event) -> bool {
        match ev {
            Event::MissionCreated {
                title,
                cwd,
                workspace,
                kind,
                solo,
                origin,
                mcp,
                skills,
                review_agent,
                review_model,
                ..
            } => {
                self.title = title.clone();
                self.cwd = cwd.clone();
                self.workspace = *workspace;
                self.kind = *kind;
                self.solo = solo.clone();
                self.origin = origin.clone();
                self.mcp.clone_from(mcp);
                self.skills.clone_from(skills);
                self.review_agent.clone_from(review_agent);
                self.review_model.clone_from(review_model);
            }
            Event::PhaseEntered { phase, round, .. } => {
                self.phase = *phase;
                self.round = *round;
                match phase {
                    Phase::Impl => {
                        for i in 0..self.slices.len() {
                            if self.rework_all || self.rework.contains(&(i as u16)) {
                                self.slice_done[i] = false;
                                self.slice_started[i] = false;
                            }
                        }
                        self.rework.clear();
                        self.rework_all = false;
                    }
                    Phase::Qa => {
                        // Rebuilt from this round's verdicts: a retried QA phase keeps
                        // the failures of the QA tasks that are not rerun.
                        self.rework.clear();
                        self.rework_all = false;
                        let n = self.slices.len();
                        for t in &self.tasks {
                            if t.round == *round
                                && t.role.is_qa()
                                && t.status != TaskStatus::Retried
                                && let Some(r) = &t.result
                            {
                                note_qa(&mut self.rework, &mut self.rework_all, n, r);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::TaskQueued {
                task, role, slice, ..
            } => {
                let pick = self.pick(*role);
                self.tasks.push(TaskInfo {
                    id: *task,
                    role: *role,
                    slice: *slice,
                    round: self.round,
                    status: TaskStatus::Queued,
                    session: None,
                    backend: None,
                    ask: None,
                    result: None,
                    reason: None,
                    handle: None,
                    terminal: None,
                    agent: pick.0,
                    model: pick.1,
                    usage_limit: None,
                });
                if let (Role::Impl, Some(s)) = (role, slice)
                    && let Some(st) = self.slice_started.get_mut(*s as usize)
                {
                    *st = true;
                }
            }
            Event::TaskStarted {
                task,
                session,
                backend,
                handle,
            } => {
                let Some(t) = self.task_mut(*task) else {
                    return false;
                };
                t.status = TaskStatus::Running;
                t.session = Some(*session);
                t.backend = Some(*backend);
                t.handle = handle.clone();
                t.terminal = handle.clone().filter(|_| *backend == BackendKind::Herdr);
                if let (Role::Impl, Some(s)) = (t.role, t.slice)
                    && let Some(x) = self.slice_session.get_mut(s as usize)
                {
                    *x = Some(*session);
                }
            }
            Event::TaskFinished { task, result } => {
                let n = self.slices.len();
                let Some(t) = self.task_mut(*task) else {
                    return false;
                };
                t.status = match result.status {
                    ResultStatus::Done => TaskStatus::Done,
                    ResultStatus::Failed => TaskStatus::Failed,
                    ResultStatus::Blocked => TaskStatus::Blocked,
                };
                t.result = Some(result.clone());
                t.ask = None;
                let (role, slice) = (t.role, t.slice);
                let ok = result.status == ResultStatus::Done;
                match role {
                    Role::Planner if ok => {
                        let mut s = result.slices.clone().unwrap_or_default();
                        if normalize_slices(&mut s).is_err() {
                            s.clear();
                        }
                        self.bad_plans = if s.is_empty() {
                            self.bad_plans.saturating_add(1)
                        } else {
                            0
                        };
                        let n = s.len();
                        self.slices = s;
                        self.ui_change = result.ui_change;
                        self.slice_done = vec![false; n];
                        self.slice_started = vec![false; n];
                        self.slice_session = vec![None; n];
                    }
                    Role::Impl if ok => {
                        if let Some(d) = slice.and_then(|s| self.slice_done.get_mut(s as usize)) {
                            *d = true;
                        }
                    }
                    r if r.is_qa() => note_qa(&mut self.rework, &mut self.rework_all, n, result),
                    _ => {}
                }
            }
            Event::TaskStalled { task, reason } => {
                if let Some(t) = self.task_mut(*task)
                    && !t.status.is_finished()
                {
                    t.status = TaskStatus::Stalled;
                    t.reason.clone_from(reason);
                }
            }
            Event::AskRaised { task, question } => {
                if let Some(t) = self.task_mut(*task) {
                    t.ask = Some(question.clone());
                }
            }
            Event::Answered { task } => {
                if let Some(t) = self.task_mut(*task) {
                    t.ask = None;
                }
            }
            Event::Approved { .. } => {}
            Event::PlanRejected { reason, .. } => self.rejection = Some(reason.clone()),
            Event::TaskRetried { task, reason } => {
                let Some(t) = self.task_mut(*task) else {
                    return false;
                };
                t.status = TaskStatus::Retried;
                t.ask = None;
                t.usage_limit = None;
                t.reason.clone_from(reason);
                if let (Role::Impl, Some(s)) = (t.role, t.slice) {
                    let s = s as usize;
                    if s < self.slices.len() {
                        self.slice_done[s] = false;
                        self.slice_started[s] = false;
                    }
                }
            }
            Event::Cancelled { .. } => {
                self.cancelled = true;
                self.phase = Phase::Blocked;
                // Stopped workers' results (or exits) that arrive later are ignored.
                for t in &mut self.tasks {
                    if !t.status.is_finished() {
                        t.status = TaskStatus::Blocked;
                        t.ask = None;
                        t.result = Some(WorkerResult {
                            status: ResultStatus::Blocked,
                            ..WorkerResult::failed("cancelled")
                        });
                    }
                }
            }
            Event::TodosChanged { .. } => {}
            Event::UsageLimit { task, limit } => {
                if let Some(t) = self.task_mut(*task) {
                    t.usage_limit = Some(limit.clone());
                }
            }
            Event::ModelSwitched { agent, model, .. } => {
                self.agent = Some(agent.clone());
                self.model = Some(model.clone());
                if let Some(solo) = &mut self.solo {
                    solo.agent.clone_from(agent);
                    solo.model.clone_from(model);
                }
                // Tasks waiting to start run on the new choice too.
                let review = self.review_agent.is_some();
                for t in self
                    .tasks
                    .iter_mut()
                    .filter(|t| t.status == TaskStatus::Queued && !(review && t.role.is_review()))
                {
                    t.agent = Some(agent.clone());
                    t.model = Some(model.clone());
                }
            }
            Event::Archived { finished, .. } => {
                self.finished = Some(*finished);
                self.archived = true;
            }
        }
        self.update_todos(ev)
    }

    /// Running tasks become stalled; solo tasks still in the queue can start after recovery.
    pub fn finish_replay(&mut self) {
        for t in &mut self.tasks {
            if t.status == TaskStatus::Running
                || (t.status == TaskStatus::Queued && self.kind == MissionKind::Full)
            {
                t.status = TaskStatus::Stalled;
            }
        }
    }
}

/// Records a QA verdict. Any index outside the plan (QA miscounted), or a failure that
/// names no valid slice, reworks every slice: a failed QA never passes silently.
fn note_qa(rework: &mut SmallVec<[u16; 4]>, all: &mut bool, n: usize, r: &WorkerResult) {
    let mut named = false;
    for &s in &r.failed_slices {
        if (s as usize) < n {
            named = true;
            if !rework.contains(&s) {
                rework.push(s);
            }
        } else {
            *all = true;
        }
    }
    if r.status != ResultStatus::Done && !named {
        *all = true;
    }
}
