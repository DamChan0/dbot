//! The one actor that owns all mission state. Backends, the file watcher and IPC
//! connections reach it only through channels (current_thread runtime, no shared locks).
#[path = "solo_actor.rs"]
mod solo_actor;

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dbot_core::mission::{Effect, Input, Mission, Policy, TaskInfo};
use dbot_core::{
    BackendKind, Event, MissionId, MissionKind, Phase, ResultStatus, Role, SessionId, Slice,
    TaskId, TaskStatus, WorkerResult, WsId,
};
use serde::{Serialize, Serializer};
use serde_json::json;
use smallvec::SmallVec;
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, oneshot};

use crate::backend::pty::kill_group;
use crate::backend::{Backend, BackendMsg, SpawnSpec};
use crate::config::{self, Config, TimeoutAction, model_ok};
use crate::gsched::Gate;
use crate::inbox::Batch;
use crate::ipc::{self, Call, Reply, Req};
use crate::lead::{self, Done, Outcome};
use crate::limit;
use crate::models;
use crate::paths::Paths;
use crate::prompt::{self, PromptCtx};
use crate::sessions::{self, Session, Sessions};
use crate::solo;
use crate::store::Store;
use crate::usage;
use crate::watch::{self, WatchMsg};
use crate::workspace::{self, ChatMsg, Effort, LeadAgent, Workspace};

/// Longest accepted mission title (it is copied into every prompt).
const MAX_TITLE: usize = 16 * 1024;
/// Times a worker is asked to rewrite an unparseable result.json before its task fails.
const MAX_REWRITES: u8 = 2;
/// Longest a limit hit waits for a fresh `dbot usage` before offering no alternatives.
const USAGE_WAIT_SECS: u64 = 5;
/// Longest accepted chat message or workspace notes.
const MAX_TEXT: usize = 64 * 1024;

/// Builds the current_thread runtime and runs the daemon until it fails or is signalled.
pub fn run_blocking(cfg: Config, paths: Paths) -> io::Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    tokio::task::LocalSet::new().block_on(&rt, run(cfg, paths))
}

/// Must run inside a `LocalSet`. Returns `AddrInUse` if another daemon answers; returns
/// Ok after SIGTERM/SIGINT, with the socket removed.
pub async fn run(cfg: Config, paths: Paths) -> io::Result<()> {
    fs::create_dir_all(paths.missions())?;
    // Prompts, results and event logs are the user's; the socket may live here too.
    fs::set_permissions(&paths.state, fs::Permissions::from_mode(0o700))?;
    let listener = bind(&paths.socket).await?;
    let (watch_tx, mut watch_rx) = mpsc::channel(64);
    let _watcher = watch::spawn_watcher(paths.state.clone(), watch_tx).map_err(io::Error::other)?;
    let (backend_tx, mut backend_rx) = mpsc::channel(256);
    let (call_tx, mut call_rx) = mpsc::channel::<Call>(32);
    let (lead_tx, mut lead_rx) = mpsc::channel(8);
    let (usage_tx, mut usage_rx) = mpsc::channel(1);
    let (models_tx, mut models_rx) = mpsc::channel(1);
    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    let mut actor = Actor::new(cfg, paths, backend_tx, lead_tx, usage_tx, models_tx)?;
    eprintln!(
        "dbotd: listening on {} (backend {:?}, impl agent {}, review agent {}, {} missions restored)",
        actor.paths.socket.display(),
        actor.backend.kind(),
        actor.cfg.impl_agent,
        actor.cfg.review_agent,
        actor.missions.len()
    );
    actor.recover().await;
    let mut timer = std::pin::pin!(None);
    let mut sweep_at = None;
    let every = (actor.cfg.minute / 4).max(Duration::from_millis(10));
    loop {
        let timeout = actor.next_timeout();
        if actor.running.iter().any(|r| !r.stalled || r.dead.is_some()) {
            sweep_at.get_or_insert_with(|| tokio::time::Instant::now() + every);
        } else {
            sweep_at = None;
        }
        let deadline = timeout.into_iter().chain(sweep_at).min();
        if deadline
            != timer
                .as_ref()
                .get_ref()
                .as_ref()
                .map(tokio::time::Sleep::deadline)
        {
            // Drop a previously polled sleep when the last eligible task leaves.
            timer.as_mut().set(deadline.map(tokio::time::sleep_until));
        }
        tokio::select! {
            r = listener.accept() => {
                if let Ok((s, _)) = r {
                    tokio::task::spawn_local(ipc::serve(s, call_tx.clone()));
                }
            }
            Some(c) = call_rx.recv() => actor.call(c).await,
            Some(w) = watch_rx.recv() => actor.watch(w).await,
            Some(b) = backend_rx.recv() => actor.backend_msg(b).await,
            Some(d) = lead_rx.recv() => actor.lead_done(d),
            Some(r) = usage_rx.recv() => actor.usage_done(r),
            Some(r) = models_rx.recv() => actor.models_done(r),
            () = async {
                if let Some(timer) = timer.as_mut().as_pin_mut() {
                    timer.await;
                }
            }, if deadline.is_some() => {
                if timeout == deadline {
                    actor.check_timeouts().await;
                }
                if sweep_at == deadline {
                    actor.sweep().await;
                    sweep_at = None;
                }
            },
            _ = term.recv() => break,
            _ = int.recv() => break,
        }
    }
    actor.kill_leads();
    eprintln!("dbotd: stopping on signal");
    let _ = fs::remove_file(&actor.paths.socket);
    Ok(())
}

async fn bind(sock: &Path) -> io::Result<UnixListener> {
    if UnixStream::connect(sock).await.is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            format!("dbotd already running on {}", sock.display()),
        ));
    }
    match fs::symlink_metadata(sock) {
        // Stale socket from a dead daemon.
        Ok(m) if m.file_type().is_socket() => fs::remove_file(sock)?,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} exists and is not a socket", sock.display()),
            ));
        }
        Err(_) => {}
    }
    if let Some(d) = sock.parent() {
        fs::create_dir_all(d)?;
    }
    let l = UnixListener::bind(sock)?;
    fs::set_permissions(sock, fs::Permissions::from_mode(0o600))?;
    Ok(l)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn blocked(msg: String) -> WorkerResult {
    WorkerResult {
        status: ResultStatus::Blocked,
        ..WorkerResult::failed(msg)
    }
}

#[derive(Serialize)]
struct SessionView<'a> {
    #[serde(flatten)]
    session: &'a Session,
    /// Unfinished missions and runs that came from this session.
    runs: usize,
}

#[derive(Serialize)]
struct Snapshot<'a> {
    backend: BackendKind,
    /// Running, waiting and blocked missions plus the finished ones kept in the list.
    missions: &'a [MissionRow<'a>],
    /// Finished missions moved out of the list, newest first.
    history: &'a [&'a Mission],
    workspaces: &'a [WsState],
    /// Agent sessions in dbot mode, still alive.
    sessions: &'a [SessionView<'a>],
    /// The configured reviewer (what a mission without its own override uses).
    reviewer: Pair<'a>,
    /// The configured worker (what a mission without its own agent uses).
    worker: Pair<'a>,
}

/// An agent and model; empty model = the agent's default.
#[derive(Serialize)]
struct Pair<'a> {
    agent: &'a str,
    model: &'a str,
    /// Every agent that can be chosen (only in `Snapshot::reviewer`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    agents: Vec<&'a str>,
}

#[derive(Serialize)]
struct MissionRow<'a> {
    #[serde(flatten)]
    mission: &'a Mission,
    /// What its review tasks run on now; none for a solo run.
    #[serde(skip_serializing_if = "Option::is_none")]
    reviewer: Option<Pair<'a>>,
}

#[derive(Serialize)]
struct Envelope<'a> {
    mission: MissionId,
    event: &'a Event,
    /// Normalized plan, sent with `PhaseEntered` so clients never re-derive it.
    #[serde(skip_serializing_if = "Option::is_none")]
    slices: Option<&'a [Slice]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ui_change: Option<bool>,
}

/// A started task the liveness sweep watches until its result arrives.
struct Run {
    task: TaskId,
    session: SessionId,
    started: Instant,
    /// When this attempt's one nudge was typed.
    nudged: Option<Instant>,
    /// TaskStalled was emitted for this attempt (idle or over the time limit).
    stalled: bool,
    /// When the worker was first seen gone, and how it ended.
    dead: Option<(Instant, Box<str>)>,
    /// The end of the output so far, for limit detection across chunk boundaries.
    carry: Vec<u8>,
    /// A usage limit was reported for this attempt.
    limited: bool,
}

enum Todo {
    Nudge(SessionId),
    Stall(String),
    Crash(Box<str>),
}

struct Turn {
    pid: u32,
    /// `chat_stop` killed it: the exit is not a failure.
    stopped: bool,
    /// First mission the lead created during this turn; attached to its reply.
    mission: Option<MissionId>,
    /// New claude session id, stored once the turn succeeded.
    claude_id: Option<String>,
}

struct WsState {
    cfg: Workspace,
    turn: Option<Turn>,
    queue: VecDeque<LeadMessage>,
}

struct LeadMessage {
    text: Box<str>,
    files: Vec<Box<str>>,
}

impl Serialize for WsState {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct View<'a> {
            #[serde(flatten)]
            ws: &'a Workspace,
            busy: bool,
            queued: usize,
        }
        View {
            ws: &self.cfg,
            busy: self.turn.is_some(),
            queued: self.queue.len(),
        }
        .serialize(s)
    }
}

/// Subscribers get at most one `{"activity":<session>}` line per session per period.
const ACTIVITY_EVERY: Duration = Duration::from_secs(1);

struct Actor {
    cfg: Config,
    paths: Paths,
    policy: Policy,
    /// Sorted by id.
    missions: Vec<Mission>,
    /// The id the next mission gets (see `Store::next_id`).
    next_mission: u32,
    store: Store,
    backend: Backend,
    backend_tx: mpsc::Sender<BackendMsg>,
    next_session: u32,
    /// Started tasks still waiting for a result, for the liveness sweep.
    running: Vec<Run>,
    /// Spawn requests of Full missions waiting for a global worker slot.
    gate: Gate<(Role, Option<u16>, Option<SessionId>)>,
    /// Alternates free slots between gated Full tasks and queued solo runs.
    solo_turn: bool,
    subs: Vec<mpsc::Sender<Rc<str>>>,
    run_waiters: Vec<solo_actor::Waiter>,
    /// Agent sessions in dbot mode (`dbot session attach`).
    sessions: Sessions,
    /// Last activity broadcast per `SessionId`.
    activity: Vec<Option<Instant>>,
    inputs: VecDeque<(MissionId, Input)>,
    effects: Vec<Effect>,
    /// Rewrite requests sent per task for an unparseable result.json.
    rewrites: SmallVec<[(TaskId, u8); 2]>,
    /// Problems stopping sessions during the current request (cancel reports them).
    warnings: Vec<String>,
    /// Sorted by id.
    workspaces: Vec<WsState>,
    next_ws: u32,
    lead_tx: mpsc::Sender<Done>,
    /// `$PATH` for lead turns and workers when a `dbot` binary sits next to this one.
    lead_path: Option<OsString>,
    usage_tx: mpsc::Sender<Result<Vec<usage::Item>, String>>,
    /// Requests waiting for the one usage fetch in flight.
    usage_waiters: Vec<oneshot::Sender<Reply>>,
    usage_cache: Option<(Instant, String)>,
    models_tx: mpsc::Sender<Result<Vec<models::Model>, String>>,
    /// Requests waiting for the one models fetch in flight.
    models_waiters: Vec<oneshot::Sender<Reply>>,
    models_cache: Option<(Instant, String)>,
}

impl Actor {
    fn new(
        cfg: Config,
        paths: Paths,
        backend_tx: mpsc::Sender<BackendMsg>,
        lead_tx: mpsc::Sender<Done>,
        usage_tx: mpsc::Sender<Result<Vec<usage::Item>, String>>,
        models_tx: mpsc::Sender<Result<Vec<models::Model>, String>>,
    ) -> io::Result<Self> {
        let policy = cfg.policy();
        let mut backend = Backend::new(&cfg, &paths);
        let mut missions = Vec::new();
        let mut next_session = 0;
        let mut next_mission = Store::next_id(&paths);
        for (id, events, last_ts) in Store::replay(&paths)? {
            next_mission = next_mission.max(id.0 + 1);
            let mut m = Mission::new(id, policy);
            for ev in &events {
                m.apply_event(ev);
            }
            m.finish_replay();
            if m.is_finished() && m.finished.is_none() {
                m.finished = Some(last_ts);
            }
            for t in &m.tasks {
                if let Some(s) = t.session {
                    next_session = next_session.max(s.0 + 1);
                    if let Some(h) = &t.handle {
                        backend.restore(s, h);
                    }
                }
            }
            missions.push(m);
        }
        if next_mission != Store::next_id(&paths)
            && let Err(e) = Store::set_next_id(&paths, next_mission)
        {
            eprintln!("dbotd: saving the next mission id: {e}");
        }
        let workspaces: Vec<WsState> = workspace::load_all(&paths)?
            .into_iter()
            .map(|cfg| WsState {
                cfg,
                turn: None,
                queue: VecDeque::new(),
            })
            .collect();
        // Ids are never reused, even after the newest workspace was deleted: missions
        // keep pointing at it.
        let next_ws = workspaces
            .iter()
            .map(|w| w.cfg.id.0)
            .chain(missions.iter().filter_map(|m| m.workspace.map(|w| w.0)))
            .max()
            .map_or(0, |n| n + 1);
        Ok(Actor {
            backend,
            store: Store::new(&paths),
            cfg,
            paths,
            policy,
            missions,
            backend_tx,
            next_session,
            next_mission,
            running: Vec::new(),
            gate: Gate::default(),
            solo_turn: false,
            subs: Vec::new(),
            run_waiters: Vec::new(),
            sessions: Sessions::default(),
            activity: Vec::new(),
            inputs: VecDeque::new(),
            effects: Vec::new(),
            rewrites: SmallVec::new(),
            warnings: Vec::new(),
            workspaces,
            next_ws,
            lead_tx,
            lead_path: lead_path(),
            usage_tx,
            usage_waiters: Vec::new(),
            usage_cache: None,
            models_tx,
            models_waiters: Vec::new(),
            models_cache: None,
        })
    }

    fn idx(&self, m: MissionId) -> Option<usize> {
        self.missions.binary_search_by_key(&m, |x| x.id).ok()
    }

    fn mission(&self, m: MissionId) -> Result<&Mission, String> {
        self.idx(m)
            .map(|i| &self.missions[i])
            .ok_or_else(|| format!("no mission {m}"))
    }

    fn task(&self, t: TaskId) -> Result<&TaskInfo, String> {
        self.mission(t.mission())?
            .task(t)
            .ok_or_else(|| format!("no task {t}"))
    }

    fn warn(&mut self, msg: String) {
        eprintln!("dbotd: {msg}");
        self.warnings.push(msg);
    }

    /// Results written while the engine was down are still picked up.
    async fn recover(&mut self) {
        let mut interrupted = Vec::new();
        for m in self.missions.iter().filter(|m| !m.phase.is_terminal()) {
            for t in m.tasks.iter().filter(|t| t.status == TaskStatus::Stalled) {
                if m.kind == MissionKind::Solo {
                    interrupted.push((t.id, t.session));
                    continue;
                }
                let Ok(bytes) = fs::read(self.paths.task_dir(m.id, t.id).join("result.json"))
                else {
                    continue;
                };
                let r = serde_json::from_slice(&bytes)
                    .unwrap_or_else(|e| WorkerResult::failed(format!("bad result: {e}")));
                self.inputs.push_back((m.id, Input::TaskFinished(t.id, r)));
            }
        }
        for (task, session) in interrupted {
            let dir = self.paths.task_dir(task.mission(), task);
            let result = if dir.join("turn.done").is_file() {
                self.worker_turn_result(task)
            } else {
                if let Some(s) = session
                    && self.backend.kind() != BackendKind::Pty
                    && let Err(e) = self.backend.stop(s).await
                {
                    self.warn(format!("stopping interrupted session {s}: {e}"));
                }
                solo::blocked("daemon restarted before the worker finished; retry the task")
            };
            self.inputs
                .push_back((task.mission(), Input::TaskFinished(task, result)));
        }
        self.pump().await;
        // Migration: state from before the limits existed is trimmed once, here.
        self.trim();
    }

    /// Persists and broadcasts an event already applied to its mission.
    fn record(&mut self, m: MissionId, ev: &Event) {
        if let Err(e) = self.store.append(m, ev) {
            eprintln!("dbotd: mission {m}: event log write failed: {e}");
        }
        self.note_mission(m, ev);
        if let Some(i) = self.idx(m) {
            let mi = &mut self.missions[i];
            if !mi.archived {
                mi.finished = mi.is_finished().then(|| mi.finished.unwrap_or_else(now_ms));
            }
        }
        if self.subs.is_empty() {
            return;
        }
        let plan = match ev {
            Event::PhaseEntered { .. } => self.idx(m).map(|i| &self.missions[i]),
            _ => None,
        };
        let line = serde_json::to_string(&Envelope {
            mission: m,
            event: ev,
            slices: plan.map(|x| &x.slices[..]),
            ui_change: plan.map(|x| x.ui_change),
        })
        .unwrap_or_default();
        self.broadcast(line.into());
    }

    fn broadcast(&mut self, line: Rc<str>) {
        // A subscriber that cannot keep up is dropped rather than buffered without bound.
        self.subs.retain(|s| s.try_send(line.clone()).is_ok());
    }

    /// Tells subscribers a session is printing (GUI typing indicator), throttled.
    fn note_activity(&mut self, s: SessionId) {
        if self.subs.is_empty() {
            return;
        }
        let i = s.0 as usize;
        if self.activity.len() <= i {
            self.activity.resize(i + 1, None);
        }
        if self.activity[i].is_some_and(|t| t.elapsed() < ACTIVITY_EVERY) {
            return;
        }
        self.activity[i] = Some(Instant::now());
        self.broadcast(format!("{{\"activity\":{}}}", s.0).into());
    }

    /// Applies an engine-originated event, then records it.
    fn emit(&mut self, m: MissionId, ev: Event) {
        let changed = self.idx(m).filter(|&i| self.missions[i].apply_event(&ev));
        self.record(m, &ev);
        if let Some(i) = changed {
            let ev = Event::TodosChanged {
                mission: m,
                todos: self.missions[i].todos.clone(),
            };
            self.record(m, &ev);
        }
    }

    async fn pump(&mut self) {
        loop {
            let Some((m, input)) = self.inputs.pop_front() else {
                if self.running.len() < self.cap() {
                    if std::mem::take(&mut self.solo_turn) {
                        if self.start_next_solo().await || self.drain_gate().await {
                            continue;
                        }
                    } else if self.drain_gate().await {
                        self.solo_turn = true;
                        continue;
                    } else if self.start_next_solo().await {
                        continue;
                    }
                }
                break;
            };
            let Some(i) = self.idx(m) else { continue };
            let mut out = std::mem::take(&mut self.effects);
            self.missions[i].apply(input, &mut out);
            let mut ended = false;
            let mut idle: SmallVec<[SessionId; 2]> = SmallVec::new();
            for eff in out.drain(..) {
                match eff {
                    Effect::Emit(ev) => {
                        match &ev {
                            Event::TaskFinished { task, .. } | Event::TaskRetried { task, .. } => {
                                self.running.retain(|r| r.task != *task);
                                self.gate.remove(*task);
                                self.rewrites.retain(|(t, _)| t != task);
                                // Only impl sessions are ever resumed.
                                if let Some(t) = self.missions[i].task(*task)
                                    && t.role != Role::Impl
                                    && let Some(s) = t.session
                                {
                                    idle.push(s);
                                }
                            }
                            Event::Cancelled { .. }
                            | Event::PhaseEntered {
                                phase: Phase::Done | Phase::Failed | Phase::Blocked,
                                ..
                            } => ended = true,
                            _ => {}
                        }
                        let trouble = match &ev {
                            Event::TaskFinished { task, result }
                                if result.status != ResultStatus::Done =>
                            {
                                Some(*task)
                            }
                            Event::TaskRetried {
                                task,
                                reason: Some(_),
                            } => Some(*task),
                            _ => None,
                        };
                        if let Some(t) = trouble {
                            self.save_tail(t).await;
                        }
                        self.record(m, &ev);
                    }
                    Effect::Spawn {
                        task,
                        role,
                        slice,
                        resume,
                    } => {
                        if self.missions[i].kind == MissionKind::Full {
                            self.gate.push(task, (role, slice, resume));
                        }
                    }
                    Effect::NeedApproval => {
                        eprintln!("dbotd: mission {m}: plan ready, run `dbot approve {m}`")
                    }
                }
            }
            self.effects = out;
            // Idle agents hold memory; Orca tabs and herdr terminals stay for the user to read.
            if self.backend.kind() == BackendKind::Pty {
                for s in idle {
                    if let Err(e) = self.backend.stop(s).await {
                        self.warn(format!("stopping session {s}: {e}"));
                    }
                }
            }
            if ended {
                self.reap(m).await;
                if self.missions[i].kind == MissionKind::Solo {
                    self.settle_run_waiters(m);
                }
                self.trim();
            }
        }
    }

    /// The mission just ended. Done: free its sessions. Blocked: stop workers still
    /// running (their results would be ignored) and, on PTY, the idle ones; their output
    /// stays for `tail`. Cancelled: stop everything (herdr: and remove its terminals).
    /// Orca tabs and herdr terminals of finished work stay open.
    async fn reap(&mut self, m: MissionId) {
        let Some(i) = self.idx(m) else { return };
        let mi = &self.missions[i];
        let pty = self.backend.kind() == BackendKind::Pty;
        let (done, cancelled) = (mi.phase == Phase::Done, mi.cancelled);
        let mut open: SmallVec<[TaskId; 4]> = SmallVec::new();
        let mut sessions: SmallVec<[SessionId; 8]> = SmallVec::new();
        for t in &mi.tasks {
            let unfinished = !t.status.is_finished();
            if unfinished {
                open.push(t.id);
            }
            if let Some(s) = t.session
                && (unfinished || mi.cancelled || pty)
            {
                sessions.push(s);
            }
        }
        sessions.sort_unstable();
        sessions.dedup();
        for t in open {
            self.save_tail(t).await;
            let r = blocked("stopped: the mission is blocked".into());
            self.emit(m, Event::TaskFinished { task: t, result: r });
        }
        self.running.retain(|r| r.task.mission() != m);
        self.gate.purge(m);
        self.rewrites.retain(|(t, _)| t.mission() != m);
        self.store.close(m);
        for s in sessions {
            let r = if done {
                self.backend.release(s)
            } else if cancelled {
                self.backend.discard(s).await
            } else {
                self.backend.stop(s).await
            };
            if let Err(e) = r {
                self.warn(format!("stopping session {s}: {e}"));
            }
        }
    }

    /// Daemon-wide cap on running workers (Full and solo).
    fn cap(&self) -> usize {
        usize::from(self.cfg.max_total_workers.max(1))
    }

    /// Starts one gated task if a global slot is free.
    async fn drain_gate(&mut self) -> bool {
        let running: Vec<TaskId> = self.running.iter().map(|r| r.task).collect();
        let cap = self.cap();
        let Some((task, (role, slice, resume))) = self.gate.pop(cap, &running) else {
            return false;
        };
        self.spawn_task(task, role, slice, resume).await;
        true
    }

    async fn spawn_task(
        &mut self,
        task: TaskId,
        role: Role,
        slice: Option<u16>,
        resume: Option<SessionId>,
    ) {
        let m = task.mission();
        let Some(i) = self.idx(m) else { return };
        let dir = self.paths.task_dir(m, task);
        let prompt_file = dir.join("prompt.md");
        let mission = &self.missions[i];
        let (notes, context_files) =
            mission
                .workspace
                .and_then(|w| self.ws_idx(w).ok())
                .map_or(("", &[][..]), |k| {
                    let w = &self.workspaces[k].cfg;
                    (&*w.notes, &w.context_files[..])
                });
        let (mut prior, mut feedback) = (String::new(), String::new());
        context(mission, role, slice, &mut prior, &mut feedback);
        let mut text = String::with_capacity(4096);
        prompt::render(
            role,
            &PromptCtx {
                title: &mission.title,
                cwd: &mission.cwd,
                task_dir: &dir,
                slice: slice.and_then(|s| mission.slices.get(s as usize).map(|x| (s, x))),
                slices: &mission.slices,
                prior: &prior,
                round: mission.round,
                feedback: &feedback,
                notes,
                context_files,
                solo: mission.solo.as_deref(),
                todos: &mission.todos,
            },
            &mut text,
        );
        let cwd = PathBuf::from(&*mission.cwd);
        let round = mission.round;

        let fail = |this: &mut Self, msg: String| {
            eprintln!("dbotd: task {task}: {msg}");
            this.inputs
                .push_back((m, Input::TaskFinished(task, blocked(msg))));
        };
        if let Err(e) = fs::create_dir_all(&dir).and_then(|_| fs::write(&prompt_file, &text)) {
            return fail(self, format!("cannot write {}: {e}", prompt_file.display()));
        }
        // portable-pty silently starts a worker in $HOME when its cwd is not a directory.
        if !cwd.is_dir() {
            let msg = format!("working directory {} is not a directory", cwd.display());
            return fail(self, msg);
        }
        let run = mission.solo.as_deref();
        let info = mission.task(task);
        let model = run.map_or_else(
            || {
                info.and_then(|t| t.model.as_deref())
                    .unwrap_or_else(|| self.cfg.model_for(role))
                    .to_owned()
            },
            |run| run.model.to_string(),
        );
        let agent = run.map_or_else(
            || {
                info.and_then(|t| t.agent.as_deref())
                    .unwrap_or_else(|| self.cfg.agent_for(role))
            },
            |run| &*run.agent,
        );
        let Some(cmd) = self.cfg.agent_cmd(agent, role) else {
            let msg = format!("unknown agent {agent:?} (see [agents] in config)");
            return fail(self, msg);
        };

        let resumed = match resume {
            Some(s) => {
                let note = format!(
                    "New instructions: read {} and follow it; it replaces the earlier ones and has a new result path.",
                    prompt_file.display()
                );
                // A session whose agent has exited cannot be resumed: spawn a fresh one,
                // its prompt carries the previous attempt and the QA findings.
                self.backend.send(s, &note).await.ok().map(|_| s)
            }
            None => None,
        };
        let session = match resumed {
            Some(s) => s,
            None => {
                let s = SessionId(self.next_session);
                self.next_session += 1;
                let mut env = vec![
                    ("DBOT_MISSION", m.0.to_string()),
                    ("DBOT_TASK", task.0.to_string()),
                    ("DBOT_ROLE", role.as_str().to_string()),
                    ("DBOT_ROUND", round.to_string()),
                    (
                        "DBOT_SLICE",
                        slice.map(|s| s.to_string()).unwrap_or_default(),
                    ),
                    ("DBOT_TASK_DIR", dir.display().to_string()),
                ];
                if let Some(p) = &self.lead_path {
                    env.push(("PATH", p.to_string_lossy().into_owned()));
                }
                if let Some(w) = mission.workspace {
                    env.push(("DBOT_WORKSPACE", w.to_string()));
                }
                let mut title = format!("dbot m{m} {}", role.as_str());
                if let Some(sl) = slice {
                    let _ = write!(title, " #{sl}");
                }
                // The prompt stays in its file: argv is visible in `ps` and size-limited.
                let instruction = format!("Read {} and follow it exactly.", prompt_file.display());
                let with_extra: Vec<Box<str>>;
                let cmd = if let Some(run) = run {
                    let worker = (role == Role::Impl)
                        .then_some(run.worker.as_deref())
                        .flatten()
                        .map(|name| solo::worker_dir(&self.paths.state, name));
                    match solo::command(&self.cfg, run, &dir, worker.as_deref(), &self.paths.home) {
                        Ok((argv, extra_env)) => {
                            env.extend(extra_env);
                            with_extra = argv;
                            &with_extra
                        }
                        Err(e) => return fail(self, e),
                    }
                } else {
                    let ws = mission
                        .workspace
                        .and_then(|w| self.ws_idx(w).ok())
                        .map(|k| &self.workspaces[k].cfg);
                    let extra = match (model.is_empty(), ws) {
                        (true, Some(ws)) => lead::worker_args(cmd, ws),
                        // A switched model: its flag, plus the workspace's effort.
                        (false, ws) => {
                            let cli = cmd
                                .first()
                                .map_or("", |c| c.rsplit('/').next().unwrap_or(c));
                            lead::model_args(cli, &model, ws.map_or(Effort::Auto, |w| w.effort))
                        }
                        (true, None) => Vec::new(),
                    };
                    env.push(("DBOT_MODEL", model.clone()));
                    let mut argv = cmd.to_vec();
                    argv.extend(extra.into_iter().map(Into::into));
                    match crate::optin::apply(
                        &self.paths.home,
                        agent,
                        &mut argv,
                        &dir,
                        &mission.mcp,
                        &mission.skills,
                    ) {
                        Ok(extra_env) => env.extend(extra_env),
                        Err(e) => return fail(self, e),
                    }
                    with_extra = argv;
                    &with_extra
                };
                let spec = SpawnSpec {
                    cmd,
                    cwd: &cwd,
                    prompt: &instruction,
                    title: &title,
                    env: &env,
                };
                if let Err(e) = self.backend.spawn(s, &spec, self.backend_tx.clone()).await {
                    return fail(self, format!("spawn {agent:?} failed: {e}"));
                }
                s
            }
        };
        self.running.push(Run {
            task,
            session,
            started: Instant::now(),
            nudged: None,
            stalled: false,
            dead: None,
            carry: Vec::new(),
            limited: false,
        });
        let backend = self.backend.kind();
        let handle = self.backend.handle(session);
        self.emit(
            m,
            Event::TaskStarted {
                task,
                session,
                backend,
                handle,
            },
        );
    }

    async fn finished(&mut self, m: MissionId, t: TaskId, r: WorkerResult) {
        self.inputs.push_back((m, Input::TaskFinished(t, r)));
        self.pump().await;
    }

    async fn watch(&mut self, w: WatchMsg) {
        match w {
            WatchMsg::Result(m, t, r) => {
                if self.mission(m).is_ok_and(|m| m.kind == MissionKind::Full) {
                    self.finished(m, t, r).await;
                }
            }
            WatchMsg::BadResult(m, t, e) => {
                if self.mission(m).is_ok_and(|m| m.kind == MissionKind::Full) {
                    self.bad_result(m, t, e).await;
                }
            }
            WatchMsg::Turn(m, t) => {
                if self.mission(m).is_ok_and(|m| {
                    m.kind == MissionKind::Solo
                        && m.task(t).is_some_and(|t| !t.status.is_finished())
                }) {
                    let r = self.worker_turn_result(t);
                    self.finished(m, t, r).await;
                }
            }
            WatchMsg::Ask(m, t, question) => {
                if self.task(t).is_ok_and(|t| !t.status.is_finished()) {
                    eprintln!("dbotd: task {t} asks: {question}  (dbot answer {t} \"...\")");
                    self.emit(m, Event::AskRaised { task: t, question });
                }
            }
        }
    }

    /// An unparseable result.json is moved aside and the worker asked to rewrite it, up
    /// to `MAX_REWRITES` times; then the task fails with the parse error.
    async fn bad_result(&mut self, m: MissionId, t: TaskId, err: Box<str>) {
        let Ok(task) = self.task(t) else { return };
        if task.status.is_finished() {
            return;
        }
        let session = task.session;
        let n = match self.rewrites.iter_mut().find(|(x, _)| *x == t) {
            Some((_, n)) => {
                *n += 1;
                *n
            }
            None => {
                self.rewrites.push((t, 1));
                1
            }
        };
        let dir = self.paths.task_dir(m, t);
        if n <= MAX_REWRITES
            && let Some(s) = session
            && fs::rename(dir.join("result.json"), dir.join("result.bad.json")).is_ok()
        {
            let note = format!(
                "Your result file {}/result.json is not valid JSON for the result contract: {err}. Write it again (to result.json.tmp, then rename it to result.json).",
                dir.display()
            );
            if self.backend.send(s, &note).await.is_ok() {
                eprintln!("dbotd: task {t}: bad result.json ({err}), asked for a rewrite");
                return;
            }
        }
        let r = WorkerResult::failed(format!("bad result.json: {err}"));
        self.finished(m, t, r).await
    }

    async fn backend_msg(&mut self, msg: BackendMsg) {
        match msg {
            BackendMsg::Output(s, bytes) => {
                self.backend.output(s, &bytes);
                self.note_activity(s);
                let Some(run) = self
                    .running
                    .iter_mut()
                    .find(|r| r.session == s && !r.limited)
                else {
                    return;
                };
                if let Some(hit) = limit::scan(&mut run.carry, &bytes) {
                    run.limited = true;
                    let t = run.task;
                    self.usage_limit(t, hit).await;
                }
            }
            BackendMsg::Exited(s, how) => {
                self.backend.exited(s);
                let Some(run) = self.running.iter_mut().find(|r| r.session == s) else {
                    return;
                };
                let t = run.task;
                let at = run.dead.as_ref().map_or_else(Instant::now, |d| d.0);
                run.dead = Some((at, how.clone()));
                let limited = run.limited;
                let m = t.mission();
                let open = self.task(t).is_ok_and(|t| !t.status.is_finished());
                let dir = self.paths.task_dir(m, t);
                let solo = self.mission(m).is_ok_and(|m| m.kind == MissionKind::Solo);
                // A worker that exited without finishing may have said why on its way out.
                if open
                    && !limited
                    && !dir
                        .join(if solo { "turn.done" } else { "result.json" })
                        .exists()
                    && let Ok(text) = self.backend.recent(s).await
                    && let Some(hit) = limit::find(&text)
                {
                    if let Some(r) = self.running.iter_mut().find(|r| r.session == s) {
                        r.limited = true;
                    }
                    return self.usage_limit(t, hit).await;
                }
                if open && solo {
                    let r = if dir.join("turn.done").is_file() {
                        self.worker_turn_result(t)
                    } else {
                        solo::blocked(format!("worker {how} before completing the turn"))
                    };
                    self.finished(m, t, r).await;
                }
                // The sweep gives mission workers time to publish the result they renamed.
            }
        }
    }

    fn next_timeout(&self) -> Option<tokio::time::Instant> {
        self.running
            .iter()
            .find(|r| !r.stalled)
            .map(|r| (r.started + self.cfg.minute * self.cfg.task_timeout_min).into())
    }

    /// Over the limit: marked stalled, or with `timeout_action = "kill"` stopped and blocked.
    async fn check_timeouts(&mut self) {
        let min = self.cfg.task_timeout_min;
        let limit = self.cfg.minute * min;
        let now = Instant::now();
        let mut over: SmallVec<[TaskId; 4]> = SmallVec::new();
        for r in &mut self.running {
            if !r.stalled && now >= r.started + limit {
                r.stalled = true;
                over.push(r.task);
            }
        }
        for t in over {
            self.stall(t, format!("timed out after {min} min")).await;
        }
    }

    /// Check the live backend only while workers are active or a crash is pending.
    async fn sweep(&mut self) {
        let sessions: SmallVec<[SessionId; 8]> = self
            .running
            .iter()
            .filter(|r| !r.stalled || r.dead.is_some())
            .map(|r| r.session)
            .collect();
        if sessions.is_empty() {
            return;
        }
        let probes = self.backend.probe(&sessions).await;
        let unit = self.cfg.minute;
        let idle = unit * self.cfg.idle_nudge_min;
        let now = Instant::now();
        let mut todo: SmallVec<[(TaskId, Todo); 4]> = SmallVec::new();
        let (missions, paths) = (&self.missions, &self.paths);
        for (r, p) in self
            .running
            .iter_mut()
            .filter(|r| !r.stalled || r.dead.is_some())
            .zip(probes)
        {
            let m = r.task.mission();
            let mission = missions
                .binary_search_by_key(&m, |x| x.id)
                .ok()
                .map(|i| &missions[i]);
            let solo = mission.is_some_and(|m| m.kind == MissionKind::Solo);
            let dir = paths.task_dir(m, r.task);
            if dir
                .join(if solo { "turn.done" } else { "result.json" })
                .exists()
            {
                continue;
            }
            if p.alive == Some(false) && r.dead.is_none() {
                r.dead = Some((now, "its session is gone".into()));
            }
            if let Some((at, how)) = &r.dead {
                if now.duration_since(*at) >= unit / 6 {
                    todo.push((r.task, Todo::Crash(how.clone())));
                }
                continue;
            }
            if r.stalled || solo {
                continue;
            }
            // A worker waiting for an answer is silent on purpose.
            let asking = mission
                .and_then(|m| m.task(r.task))
                .is_some_and(|t| t.ask.is_some());
            if let Some(out) = p.last_output
                && !idle.is_zero()
                && !asking
            {
                let out = out.max(r.started);
                if now.saturating_duration_since(out.max(r.nudged.unwrap_or(out))) >= idle {
                    if r.nudged.is_none() {
                        r.nudged = Some(now);
                        todo.push((r.task, Todo::Nudge(r.session)));
                    } else {
                        r.stalled = true;
                        let mins = now.saturating_duration_since(out).as_millis()
                            / unit.as_millis().max(1);
                        todo.push((r.task, Todo::Stall(format!("idle {mins}m"))));
                    }
                }
            }
        }
        for (t, d) in todo {
            match d {
                Todo::Nudge(s) => {
                    if !self.limit_in_output(t, s).await {
                        self.nudge(t, s).await
                    }
                }
                Todo::Stall(reason) => {
                    let session = self.task(t).ok().and_then(|x| x.session);
                    if let Some(s) = session
                        && self.limit_in_output(t, s).await
                    {
                        continue;
                    }
                    self.stall(t, reason).await
                }
                Todo::Crash(how) => self.crashed(t, how).await,
            }
        }
    }

    /// A silent worker (Orca and herdr send no output events) may be sitting at a limit
    /// message; true when it was, and the task is blocked with the alternatives.
    async fn limit_in_output(&mut self, t: TaskId, s: SessionId) -> bool {
        if self.running.iter().any(|r| r.task == t && r.limited) {
            return true;
        }
        let Ok(text) = self.backend.recent(s).await else {
            return false;
        };
        let Some(hit) = limit::find(&text) else {
            return false;
        };
        if let Some(r) = self.running.iter_mut().find(|r| r.task == t) {
            r.limited = true;
        }
        self.usage_limit(t, hit).await;
        true
    }

    /// The worker hit its provider's usage limit: block the task now (no idle wait) with
    /// the other agent/model pairs that have headroom, from the same data as `dbot usage`.
    async fn usage_limit(&mut self, t: TaskId, hit: limit::Hit) {
        let m = t.mission();
        let Some((agent, model, session)) = self.mission(m).ok().and_then(|mi| {
            let task = mi.task(t).filter(|x| !x.status.is_finished())?;
            let (agent, model) = match mi.solo.as_deref() {
                Some(s) => (s.agent.to_string(), s.model.to_string()),
                None => (
                    task.agent
                        .as_deref()
                        .unwrap_or_else(|| self.cfg.agent_for(task.role))
                        .to_owned(),
                    task.model
                        .as_deref()
                        .unwrap_or_else(|| self.cfg.model_for(task.role))
                        .to_owned(),
                ),
            };
            Some((agent, model, task.session))
        }) else {
            return;
        };
        let provider = limit::provider_of(&hit, &agent, &model);
        let items = self.usage_items().await;
        let alts = limit::alternatives(&items, &self.cfg.fallbacks, &provider, (&agent, &model), t);
        let found = limit::build(hit, provider, &agent, &model, alts);
        eprintln!("dbotd: task {t} hit a usage limit ({})", found.line);
        self.save_tail(t).await;
        let result = found.result();
        self.emit(
            m,
            Event::UsageLimit {
                task: t,
                limit: Box::new(found),
            },
        );
        // Finished first, so the worker's exit is not taken for a crash.
        self.finished(m, t, result).await;
        if let Some(s) = session
            && let Err(e) = self.backend.stop(s).await
        {
            self.warn(format!("stopping session {s}: {e}"));
        }
    }

    /// Usage items from the cache, else fetched now (bounded: the actor waits for it).
    // ponytail: blocks the actor up to USAGE_WAIT_SECS once per limit hit; fine at that rate.
    async fn usage_items(&self) -> Vec<usage::Item> {
        if let Some((at, line)) = &self.usage_cache
            && at.elapsed() < Duration::from_secs(usage::CACHE_SECS)
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(line)
            && let Ok(items) = serde_json::from_value(v["items"].clone())
        {
            return items;
        }
        let wait = Duration::from_secs(USAGE_WAIT_SECS);
        match tokio::time::timeout(wait, usage::fetch(&self.cfg.usage_cmd)).await {
            Ok(Ok(items)) => items,
            _ => Vec::new(),
        }
    }

    async fn nudge(&mut self, t: TaskId, s: SessionId) {
        let result = self.paths.task_dir(t.mission(), t).join("result.json");
        let note = format!(
            "dbot: {} is not written yet. Finish and write it, or write it with \"status\": \"blocked\" and the reason. / result.json이 아직 없어요: 마무리해서 쓰거나, 막혔다면 status blocked와 이유를 써 주세요.",
            result.display()
        );
        match self.backend.send(s, &note).await {
            Ok(()) => eprintln!("dbotd: task {t} is idle, nudged it"),
            Err(e) => eprintln!("dbotd: task {t} is idle, nudge failed: {e}"),
        }
    }

    /// `timeout_action = "mark"`: shown as stalled, a late result is still accepted.
    /// `"kill"`: stopped and blocked.
    async fn stall(&mut self, t: TaskId, reason: String) {
        let m = t.mission();
        if self.cfg.timeout_action == TimeoutAction::Mark {
            eprintln!("dbotd: task {t} stalled ({reason})");
            self.save_tail(t).await;
            let reason = Some(reason.into());
            self.emit(m, Event::TaskStalled { task: t, reason });
            return;
        }
        eprintln!("dbotd: task {t} stalled ({reason}), stopping it");
        let session = self.task(t).ok().and_then(|x| x.session);
        // Finished first, so the worker's exit is not taken for a crash.
        self.finished(m, t, blocked(format!("{reason}; stopped")))
            .await;
        if let Some(s) = session
            && let Err(e) = self.backend.stop(s).await
        {
            self.warn(format!("stopping session {s}: {e}"));
        }
    }

    /// The worker is gone without a result: one fresh attempt, then the task is blocked.
    async fn crashed(&mut self, t: TaskId, how: Box<str>) {
        let Ok(task) = self.task(t) else { return };
        if task.status.is_finished() {
            return;
        }
        let session = task.session;
        let m = t.mission();
        if self.mission(m).is_ok_and(|m| m.kind == MissionKind::Solo) {
            self.finished(
                m,
                t,
                solo::blocked(format!("worker {how} before completing the turn")),
            )
            .await;
            return;
        }
        let mut reason = format!("worker exited without result.json ({how})");
        if self.paths.task_dir(m, t).join("result.bad.json").exists() {
            reason.push_str("; its last one was invalid");
        }
        eprintln!("dbotd: task {t}: {reason}");
        // Children left in a dead PTY worker's group go too; an Orca tab stays to read.
        if self.backend.kind() == BackendKind::Pty
            && let Some(s) = session
            && let Err(e) = self.backend.stop(s).await
        {
            self.warn(format!("stopping session {s}: {e}"));
        }
        self.inputs.push_back((m, Input::Crashed(t, reason.into())));
        self.pump().await;
    }

    /// Saves the task's recent output to `<task>/tail.txt` (`dbot status` shows its end).
    async fn save_tail(&mut self, t: TaskId) {
        let Some(s) = self.task(t).ok().and_then(|x| x.session) else {
            return;
        };
        let text = match self.backend.recent(s).await {
            Ok(x) if !x.is_empty() => x,
            _ => return,
        };
        let path = self.paths.task_dir(t.mission(), t).join("tail.txt");
        if let Err(e) = fs::write(&path, text) {
            eprintln!("dbotd: {}: {e}", path.display());
        }
    }

    /// Finished missions moved out of the list, newest first.
    fn history(&self) -> Vec<&Mission> {
        let mut h: Vec<&Mission> = self.missions.iter().filter(|m| m.archived).collect();
        h.sort_by_key(|m| std::cmp::Reverse((m.finished, m.id)));
        h
    }

    fn snapshot(&self) -> String {
        let active: Vec<MissionRow> = self
            .missions
            .iter()
            .filter(|m| !m.archived)
            .map(|m| MissionRow {
                mission: m,
                reviewer: self.reviewer_of(m),
            })
            .collect();
        serde_json::to_string(&Snapshot {
            backend: self.backend.kind(),
            missions: &active,
            history: &self.history(),
            workspaces: &self.workspaces,
            sessions: &self.session_views(),
            reviewer: Pair {
                agents: self
                    .cfg
                    .agents
                    .iter()
                    .filter(|a| !a.cmd.is_empty())
                    .map(|a| &*a.name)
                    .collect(),
                ..self.reviewer()
            },
            worker: Pair {
                agents: self
                    .cfg
                    .agents
                    .iter()
                    .filter(|a| !a.cmd.is_empty())
                    .map(|a| &*a.name)
                    .collect(),
                ..self.worker()
            },
        })
        .unwrap_or_else(ipc::error_line)
    }

    /// The configured reviewer.
    fn reviewer(&self) -> Pair<'_> {
        Pair {
            agent: &self.cfg.review_agent,
            model: self.cfg.model_for(Role::QaReview),
            agents: Vec::new(),
        }
    }

    /// The agent and model `m`'s review tasks start on now: its own pair, else the pair
    /// every role of it runs on, else the configured reviewer.
    fn reviewer_of<'a>(&'a self, m: &'a Mission) -> Option<Pair<'a>> {
        if m.kind == MissionKind::Solo {
            return None;
        }
        Some(match (&m.review_agent, &m.agent) {
            (Some(agent), _) => Pair {
                agent,
                model: m.review_model.as_deref().unwrap_or(""),
                agents: Vec::new(),
            },
            (None, Some(agent)) => Pair {
                agent,
                model: m.model.as_deref().unwrap_or(""),
                agents: Vec::new(),
            },
            _ => self.reviewer(),
        })
    }

    /// `dbot reviewer`: reads the reviewer, or changes it in the config file and live.
    /// Tasks already running keep their agent and model.
    fn set_reviewer(
        &mut self,
        agent: Option<Box<str>>,
        model: Option<Box<str>>,
    ) -> Result<String, String> {
        match (agent, model) {
            (None, Some(_)) => return Err("a model needs an agent".into()),
            (None, None) => {}
            (Some(agent), model) => {
                let (agent, model) = self.pair_ok(&agent, model.as_deref().unwrap_or(""))?;
                config::write_reviewer(&self.paths.config, &agent, &model)?;
                self.cfg.set_reviewer(&agent, &model);
                let line = json!({ "t": "Reviewer", "reviewer": self.reviewer() }).to_string();
                self.broadcast(line.into());
            }
        }
        Ok(json!({ "ok": true, "reviewer": self.reviewer() }).to_string())
    }

    /// The configured worker (planner, recon, impl, QA verify/UI).
    fn worker(&self) -> Pair<'_> {
        Pair {
            agent: &self.cfg.impl_agent,
            model: self.cfg.model_for(Role::Impl),
            agents: Vec::new(),
        }
    }

    /// `dbot worker`: reads the worker, or changes it in the config file and live.
    /// Tasks already running keep their agent and model.
    fn set_worker(
        &mut self,
        agent: Option<Box<str>>,
        model: Option<Box<str>>,
    ) -> Result<String, String> {
        match (agent, model) {
            (None, Some(_)) => return Err("a model needs an agent".into()),
            (None, None) => {}
            (Some(agent), model) => {
                let (agent, model) = self.pair_ok(&agent, model.as_deref().unwrap_or(""))?;
                config::write_worker(&self.paths.config, &agent, &model)?;
                self.cfg.set_worker(&agent, &model);
                let line = json!({ "t": "Worker", "worker": self.worker() }).to_string();
                self.broadcast(line.into());
            }
        }
        Ok(json!({ "ok": true, "worker": self.worker() }).to_string())
    }

    /// Active (unfinished, not archived) missions and runs started from this session.
    fn session_runs(&self, id: &str) -> usize {
        self.missions
            .iter()
            .filter(|m| {
                !m.archived
                    && !m.cancelled
                    && !m.phase.is_terminal()
                    && m.origin.as_deref() == Some(id)
            })
            .count()
    }

    fn session_views(&self) -> Vec<SessionView<'_>> {
        self.sessions
            .active(now_ms(), sessions::pid_alive)
            .map(|session| SessionView {
                session,
                runs: self.session_runs(&session.id),
            })
            .collect()
    }

    /// Tells subscribers the set of sessions changed.
    fn sessions_changed(&mut self) {
        let line = json!({ "t": "Sessions", "sessions": self.session_views() }).to_string();
        self.broadcast(line.into());
    }

    /// Errors for a mission that is in history: it is read-only.
    fn live(&self, m: MissionId) -> Result<&Mission, String> {
        let mi = self.mission(m)?;
        if mi.archived {
            return Err(format!("mission {m} is in history (read-only)"));
        }
        Ok(mi)
    }

    /// An agent that exists plus a model that is safe in its argv.
    fn pair_ok(&self, agent: &str, model: &str) -> Result<(Box<str>, Box<str>), String> {
        let agent = agent.trim();
        if self.cfg.agent_cmd(agent, Role::Impl).is_none() {
            return Err(format!("unknown agent {agent:?} (see [agents] in config)"));
        }
        Ok((agent.into(), model_ok(model)?.into()))
    }

    /// What `dbot retry --agent --model` switches the task's mission to: an omitted
    /// agent keeps the task's, an omitted model keeps its too unless the agent changed.
    fn resolve_switch(
        &self,
        task: TaskId,
        agent: Option<&str>,
        model: Option<&str>,
    ) -> Result<(Box<str>, Box<str>), String> {
        let mi = self.mission(task.mission())?;
        let t = self.task(task)?;
        let (cur_agent, cur_model) = match mi.solo.as_deref() {
            Some(s) => (&*s.agent, &*s.model),
            None => (
                t.agent
                    .as_deref()
                    .unwrap_or_else(|| self.cfg.agent_for(t.role)),
                t.model
                    .as_deref()
                    .unwrap_or_else(|| self.cfg.model_for(t.role)),
            ),
        };
        let agent = agent.map_or(cur_agent, str::trim);
        let model = match model {
            Some(m) => m,
            None if agent == cur_agent => cur_model,
            None => "",
        };
        if let Some(solo) = mi.solo.as_deref()
            && solo.worker.is_some()
            && !matches!(agent, "omp" | "claude" | "codex" | "fake")
        {
            return Err(format!("named workers do not support agent {agent:?}"));
        }
        self.pair_ok(agent, model)
    }

    /// Records the switch; a named worker keeps it for its later turns.
    fn switch_model(
        &mut self,
        task: TaskId,
        agent: Box<str>,
        model: Box<str>,
    ) -> Result<(), String> {
        let m = task.mission();
        let worker = self
            .mission(m)?
            .solo
            .as_deref()
            .and_then(|s| s.worker.as_deref())
            .map(|name| solo::worker_dir(&self.paths.state, name));
        if let Some(dir) = worker
            && let Some(mut w) =
                solo::Worker::read(&dir).map_err(|e| format!("reading worker: {e}"))?
        {
            // Another agent cannot resume this one's session.
            if w.agent != agent {
                w.session = None;
            }
            w.agent = agent.clone();
            w.model = model.clone();
            w.save(&dir).map_err(|e| format!("saving worker: {e}"))?;
        }
        self.emit(
            m,
            Event::ModelSwitched {
                mission: m,
                task: Some(task),
                agent,
                model,
            },
        );
        Ok(())
    }

    fn next_id(&self) -> Result<MissionId, String> {
        if self.next_mission > MissionId::MAX {
            return Err("mission id space exhausted".into());
        }
        Ok(MissionId(self.next_mission))
    }

    /// Called once the new mission's directory exists. The counter is on disk because the
    /// newest mission may be deleted from history and its id must not come back.
    fn claim_id(&mut self, id: MissionId) {
        self.next_mission = id.0 + 1;
        if let Err(e) = Store::set_next_id(&self.paths, self.next_mission) {
            self.warn(format!("saving the next mission id: {e}"));
        }
    }

    /// Keeps at most `keep_finished` finished missions in the list (the oldest go to
    /// history) and `history_limit` in history (the oldest are deleted with their files).
    fn trim(&mut self) {
        let oldest_first = |archived: bool, missions: &[Mission]| {
            let mut v: Vec<(Option<u64>, MissionId)> = missions
                .iter()
                .filter(|m| m.archived == archived && (archived || m.is_finished()))
                .map(|m| (m.finished, m.id))
                .collect();
            v.sort_unstable();
            v
        };
        let listed = oldest_first(false, &self.missions);
        for &(_, id) in &listed[..listed.len().saturating_sub(self.cfg.keep_finished)] {
            self.archive(id);
        }
        let kept = oldest_first(true, &self.missions);
        for &(_, id) in &kept[..kept.len().saturating_sub(self.cfg.history_limit)] {
            self.purge(id);
        }
    }

    fn archive(&mut self, id: MissionId) {
        let Some(i) = self.idx(id) else { return };
        let finished = self.missions[i].finished.unwrap_or_else(now_ms);
        self.emit(
            id,
            Event::Archived {
                mission: id,
                finished,
            },
        );
        self.store.close(id);
    }

    /// Deletes a history entry: its state directory holds the event log, prompts, results
    /// and worker logs.
    fn purge(&mut self, id: MissionId) {
        let Some(i) = self.idx(id) else { return };
        self.missions.remove(i);
        self.store.close(id);
        if let Err(e) = fs::remove_dir_all(self.paths.mission_dir(id)) {
            eprintln!("dbotd: deleting mission {id}: {e}");
        }
        self.broadcast(
            json!({ "t": "MissionDeleted", "id": id })
                .to_string()
                .into(),
        );
    }

    /// `dbot remove`: all of `ids` must be finished and still in the list.
    fn remove(&mut self, ids: &[MissionId]) -> Result<String, String> {
        for &id in ids {
            let m = self.live(id)?;
            if !m.is_finished() {
                return Err(format!(
                    "mission {id} is {}: only done, failed or cancelled missions can be removed",
                    if m.phase.is_terminal() {
                        "blocked"
                    } else {
                        "running"
                    }
                ));
            }
        }
        for &id in ids {
            self.archive(id);
        }
        self.trim();
        Ok(json!({ "ok": true, "removed": ids }).to_string())
    }

    async fn call(&mut self, call: Call) {
        let Call::Request { req, reply } = call else {
            self.run_waiters.retain(|w| !w.is_closed());
            return;
        };
        let req = *req;
        if let Req::Usage { refresh } = req {
            return self.usage(refresh, reply);
        }
        if let Req::Models { refresh } = req {
            return self.models(refresh, reply);
        }
        if let Req::Wait { ids } = req {
            return self.wait_runs(ids, reply);
        }
        let r = if let Req::Subscribe = req {
            self.subs.retain(|s| !s.is_closed());
            let (tx, rx) = mpsc::channel(256);
            self.subs.push(tx);
            Reply::Stream(self.snapshot(), rx)
        } else {
            self.warnings.clear();
            Reply::Line(self.handle(req).await.unwrap_or_else(ipc::error_line))
        };
        let _ = reply.send(r);
    }

    async fn handle(&mut self, req: Req) -> Result<String, String> {
        let ok = || json!({ "ok": true }).to_string();
        match req {
            Req::Run(req) => self.create_run(req).await,
            Req::Workers => self.workers(),
            Req::Create {
                title,
                cwd,
                isolate,
                workspace,
                origin,
                agent,
                model,
                mcp,
                skills,
                review_agent,
                review_model,
            } => {
                if isolate {
                    return Err("isolate is not supported yet".into());
                }
                if title.trim().is_empty() {
                    return Err("the mission title is empty".into());
                }
                if title.len() > MAX_TITLE {
                    return Err(format!(
                        "the mission title is longer than {} KiB; put details in a file and refer to it",
                        MAX_TITLE / 1024
                    ));
                }
                // Chosen up front: every role of the mission runs on this pair.
                let chosen = match (agent.as_deref(), model.as_deref()) {
                    (None, None) => None,
                    (None, Some(_)) => return Err("--model needs --agent".into()),
                    (Some(a), m) => Some(self.pair_ok(a, m.unwrap_or(""))?),
                };
                let review = match (review_agent.as_deref(), review_model.as_deref()) {
                    (None, None) => None,
                    (None, Some(_)) => return Err("--review-model needs --review-agent".into()),
                    (Some(a), m) => Some(self.pair_ok(a, m.unwrap_or(""))?),
                };
                let mcp = crate::optin::normalize("MCP server", mcp)?;
                let skills = crate::optin::normalize("skill", skills)?;
                let mut used: Vec<&str> = Role::ALL
                    .iter()
                    .map(|&r| match (&review, &chosen) {
                        (Some((a, _)), _) if r.is_review() => &**a,
                        (_, Some((a, _))) => &**a,
                        _ => self.cfg.agent_for(r),
                    })
                    .collect();
                used.sort_unstable();
                used.dedup();
                crate::optin::check(&self.paths.home, &used, &mcp, &skills)?;
                let wi = workspace.map(|w| self.ws_idx(w)).transpose()?;
                let cwd = match (cwd, wi) {
                    (Some(c), _) => c,
                    (None, Some(k)) => self.workspaces[k].cfg.cwd.clone(),
                    (None, None) => {
                        return Err("cwd is required (or a workspace to take it from)".into());
                    }
                };
                let id = self.next_id()?;
                // portable-pty silently runs a worker in $HOME when its cwd is not a
                // directory, and workers run with approvals off.
                let dir = Path::new(&*cwd);
                if !dir.is_absolute() || !dir.is_dir() {
                    return Err(format!(
                        "cwd {cwd:?} is not an absolute path to an existing directory"
                    ));
                }
                fs::create_dir_all(self.paths.mission_dir(id).join("tasks"))
                    .map_err(|e| e.to_string())?;
                self.claim_id(id);
                self.missions.push(Mission::new(id, self.policy));
                self.emit(
                    id,
                    Event::MissionCreated {
                        id,
                        title,
                        cwd,
                        workspace,
                        kind: MissionKind::Full,
                        solo: None,
                        origin: origin.filter(|o| sessions::valid_id(o)),
                        mcp,
                        skills,
                        review_agent: review.as_ref().map(|r| r.0.clone()),
                        review_model: review.map(|r| r.1),
                    },
                );
                if let Some((agent, model)) = chosen {
                    self.emit(
                        id,
                        Event::ModelSwitched {
                            mission: id,
                            task: None,
                            agent,
                            model,
                        },
                    );
                }
                // A mission the lead creates during its turn is attached to its reply.
                if let Some(k) = wi
                    && let Some(t) = self.workspaces[k].turn.as_mut()
                    && t.mission.is_none()
                {
                    t.mission = Some(id);
                }
                self.inputs.push_back((id, Input::Start));
                self.pump().await;
                Ok(json!({ "ok": true, "mission": id }).to_string())
            }
            Req::WsCreate {
                name,
                cwd,
                branch,
                notes,
                context_files,
                lead_agent,
                model,
                effort,
            } => {
                self.ws_create(
                    name,
                    cwd,
                    branch,
                    notes,
                    context_files,
                    lead_agent,
                    model,
                    effort,
                )
                .await
            }
            Req::WsUpdate {
                id,
                name,
                notes,
                context_files,
                lead_agent,
                model,
                effort,
            } => self.ws_update(id, name, notes, context_files, lead_agent, model, effort),
            Req::WsDelete { id } => self.ws_delete(id),
            Req::Chat {
                workspace,
                text,
                files,
            } => self.chat(workspace, text, &files),
            Req::ChatStop { workspace } => self.chat_stop(workspace),
            Req::ChatHistory { workspace, limit } => self.chat_history(workspace, limit),
            Req::Reviewer { agent, model } => self.set_reviewer(agent, model),
            Req::Worker { agent, model } => self.set_worker(agent, model),
            Req::Usage { .. } | Req::Models { .. } | Req::Wait { .. } => {
                unreachable!("answered in call()")
            }
            Req::Snapshot | Req::Subscribe => Ok(self.snapshot()),
            Req::SessionAttach {
                harness,
                id,
                cwd,
                title,
                pid,
            } => {
                let now = now_ms();
                let session = Session {
                    harness,
                    id: id.clone(),
                    cwd,
                    title,
                    pid,
                    since: now,
                    seen: now,
                };
                if self.sessions.attach(session, now, sessions::pid_alive)? {
                    self.sessions_changed();
                }
                Ok(json!({ "ok": true, "runs": self.session_runs(&id) }).to_string())
            }
            Req::SessionDetach { id } => {
                let now = now_ms();
                let pruned = self.sessions.prune(now, sessions::pid_alive);
                if self.sessions.detach(&id) || pruned {
                    self.sessions_changed();
                }
                Ok(ok())
            }
            Req::Remove { missions } => self.remove(&missions),
            Req::History => Ok(json!({ "ok": true, "history": self.history() }).to_string()),
            Req::Todo { mission, edit } => {
                let list = &self.mission(mission)?.todos;
                if let Some(edit) = edit {
                    self.live(mission)?;
                    let index = list
                        .iter()
                        .position(|t| t.id == edit.id)
                        .ok_or_else(|| format!("mission {mission} has no todo {}", edit.id))?;
                    if list[index].done != edit.done {
                        let mut todos = list.clone();
                        todos[index].done = edit.done;
                        self.emit(mission, Event::TodosChanged { mission, todos });
                    }
                }
                Ok(json!({"ok": true, "todos": self.mission(mission)?.todos}).to_string())
            }
            Req::Approve { mission } | Req::Reject { mission, .. }
                if self.mission(mission)?.phase != Phase::PlanReview =>
            {
                Err(format!(
                    "mission {mission} is not waiting for plan approval"
                ))
            }
            Req::Approve { mission } => {
                self.inputs.push_back((mission, Input::Approve));
                self.pump().await;
                Ok(ok())
            }
            Req::Reject { mission, reason } => {
                self.inputs.push_back((mission, Input::Reject(reason)));
                self.pump().await;
                Ok(ok())
            }
            Req::Retry { task, agent, model } => {
                let t = self.task(task)?;
                let mi = self.live(task.mission())?;
                mi.check_retry(task)
                    .map_err(|e| format!("cannot retry task {task}: {e}"))?;
                let switch = if agent.is_some() || model.is_some() {
                    Some(self.resolve_switch(task, agent.as_deref(), model.as_deref())?)
                } else {
                    None
                };
                // A still-running attempt is stopped; its late result is then ignored.
                let old = t.session.filter(|_| !t.status.is_finished());
                if let Some(s) = old
                    && let Err(e) = self.backend.stop(s).await
                {
                    self.warn(format!("stopping session {s}: {e}"));
                }
                if let Some((agent, model)) = switch {
                    self.switch_model(task, agent, model)?;
                }
                self.inputs.push_back((task.mission(), Input::Retry(task)));
                self.pump().await;
                Ok(json!({ "ok": true, "warnings": self.warnings }).to_string())
            }
            Req::Cancel { mission } => {
                let mi = self.live(mission)?;
                if mi.cancelled {
                    return Err(format!("mission {mission} is already cancelled"));
                }
                if mi.phase == Phase::Done {
                    return Err(format!("mission {mission} is already done"));
                }
                self.inputs.push_back((mission, Input::Cancel));
                self.pump().await;
                Ok(json!({ "ok": true, "warnings": self.warnings }).to_string())
            }
            Req::Answer { task, text, force } => {
                let t = self.task(task)?;
                // Keys typed into a session that is not waiting for an answer land in
                // whatever runs there (an idle agent, or a bare shell).
                if t.ask.is_none() && !force {
                    return Err(format!(
                        "task {task} has no pending question (--force types into its session anyway)"
                    ));
                }
                text_ok(&text, "the answer")?;
                let dir = self.paths.task_dir(task.mission(), task);
                let ask = dir.join("ask.json");
                let helper = fs::read(&ask)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                    .is_some_and(|v| v["helper"] == true);
                if helper {
                    if t.status.is_finished() {
                        return Err(format!("task {task} is already finished"));
                    }
                    let answered = dir.join("ask.answered.json");
                    fs::rename(&ask, &answered).map_err(|e| e.to_string())?;
                    if let Err(e) = solo::write_json(&dir.join("answer.json"), &text) {
                        if let Err(restore) = fs::rename(&answered, &ask) {
                            self.warn(format!("restoring question for task {task}: {restore}"));
                        }
                        return Err(format!("saving answer: {e}"));
                    }
                    self.emit(task.mission(), Event::Answered { task });
                    return Ok(ok());
                }
                let s = t
                    .session
                    .ok_or_else(|| format!("task {task} has no session"))?;
                self.backend
                    .send(s, &text)
                    .await
                    .map_err(|e| e.to_string())?;
                let _ = fs::rename(ask, dir.join("ask.answered.json"));
                self.emit(task.mission(), Event::Answered { task });
                Ok(ok())
            }
            Req::Send {
                task,
                lead,
                workspace,
                broadcast,
                from,
                text,
                files,
            } => {
                // Who the recipient is told the message is from, and that sender's workspace.
                let (label, from_ws) = match from {
                    Some(f) => {
                        let role = self.task(f)?.role.as_str();
                        let ws = self.mission(f.mission())?.workspace;
                        (format!("task {f} {role}"), ws)
                    }
                    None => ("user".to_owned(), None),
                };
                match (task, lead, broadcast) {
                    (Some(t), false, None) => self.send_inbox(t, &label, &text, &files).await,
                    (None, true, None) => {
                        let ws = workspace.or(from_ws).ok_or(
                            "which lead? pass --workspace, or send from a worker of a workspace mission",
                        )?;
                        if text.trim().is_empty() && files.is_empty() {
                            return Err("the message is empty".into());
                        }
                        let text = match from {
                            Some(_) => format!("[from {label}] {text}").into(),
                            None => text,
                        };
                        self.chat(ws, text, &files)
                    }
                    (None, false, Some(m)) => {
                        let to: SmallVec<[TaskId; 8]> = self
                            .mission(m)?
                            .tasks
                            .iter()
                            .filter(|t| {
                                Some(t.id) != from && !t.status.is_finished() && t.session.is_some()
                            })
                            .map(|t| t.id)
                            .collect();
                        if to.is_empty() {
                            return Err(format!("mission {m} has no other running task"));
                        }
                        let mut sent = 0;
                        for t in to {
                            match self.send_inbox(t, &label, &text, &files).await {
                                Ok(_) => sent += 1,
                                Err(e) => self.warn(format!("task {t}: {e}")),
                            }
                        }
                        Ok(
                            json!({"ok": true, "sent": sent, "warnings": self.warnings})
                                .to_string(),
                        )
                    }
                    _ => Err("send needs one target: a task, lead, or broadcast".into()),
                }
            }
            Req::Tail { session } => {
                let mut raw = Vec::new();
                self.backend
                    .tail(session, &mut raw)
                    .await
                    .map_err(|e| format!("session {session}: {e}"))?;
                let mut b64 = String::with_capacity(raw.len() / 3 * 4 + 4);
                ipc::b64_encode(&raw, &mut b64);
                Ok(json!({ "ok": true, "bytes": b64 }).to_string())
            }
            Req::Open { session } => {
                self.backend
                    .open(session)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(ok())
            }
        }
    }
}

/// Earlier-phase summaries (`prior`) and feedback sections for a worker's prompt.
fn context(m: &Mission, role: Role, slice: Option<u16>, prior: &mut String, feedback: &mut String) {
    fn summary(t: &TaskInfo) -> &str {
        t.result
            .as_ref()
            .map_or_else(|| t.reason.as_deref().unwrap_or(""), |r| &r.summary)
    }
    // A rerun (retry, crash) learns why the previous attempt of this round ended; impl
    // gets its previous attempt below, across rounds.
    if role != Role::Impl
        && let Some(t) = m.tasks.iter().rev().find(|t| {
            t.role == role
                && t.slice == slice
                && t.round == m.round
                && t.status.is_finished()
                && t.status != TaskStatus::Done
        })
    {
        let _ = writeln!(
            prior,
            "Your previous attempt ({:?}): {}",
            t.status,
            summary(t)
        );
    }
    let last_done = |r: Role, slice: Option<u16>| {
        m.tasks
            .iter()
            .rev()
            .find(|t| t.role == r && t.slice == slice && t.status == TaskStatus::Done)
    };
    if role != Role::Planner
        && let Some(t) = last_done(Role::Planner, None)
    {
        let _ = writeln!(prior, "Plan: {}", summary(t));
    }
    if !matches!(role, Role::Planner | Role::Recon)
        && let Some(t) = last_done(Role::Recon, None)
    {
        let _ = writeln!(prior, "Recon: {}", summary(t));
    }
    if role.is_qa() {
        if m.kind == MissionKind::Solo
            && let Some(t) = last_done(Role::Impl, None)
        {
            let _ = writeln!(prior, "Implementation: {}", summary(t));
        }
        for (i, s) in m.slices.iter().enumerate() {
            if let Some(t) = last_done(Role::Impl, Some(i as u16)) {
                let _ = writeln!(prior, "Impl {i} ({}): {}", s.name, summary(t));
            }
        }
    }
    match role {
        Role::Impl => {
            // A fresh session (resume impossible, or a retry) still learns what came before.
            if let Some(t) = m
                .tasks
                .iter()
                .rev()
                .find(|t| t.role == Role::Impl && t.slice == slice && t.status.is_finished())
            {
                let _ = writeln!(
                    prior,
                    "Your previous attempt on this slice ({:?}): {}",
                    t.status,
                    summary(t)
                );
            }
            if m.round > 0 {
                for t in m.tasks.iter().filter(|t| {
                    t.role.is_qa() && t.round + 1 == m.round && t.status != TaskStatus::Retried
                }) {
                    let Some(r) = &t.result else { continue };
                    if r.status != ResultStatus::Done || !r.failed_slices.is_empty() {
                        if feedback.is_empty() {
                            feedback.push_str("## QA findings to fix\n");
                        }
                        let _ = writeln!(feedback, "{}: {}", t.role.as_str(), r.summary);
                        for b in &r.blockers {
                            let _ = writeln!(feedback, "- {b}");
                        }
                    }
                }
            }
        }
        Role::Planner => {
            let Some(t) = last_done(Role::Planner, None) else {
                return;
            };
            if m.slices.is_empty() {
                feedback.push_str(
                    "## Previous plan\nThe previous plan had no slices, or its slices had cyclic dependencies. Produce a plan with at least one slice and acyclic deps.\n",
                );
                return;
            }
            let _ = write!(feedback, "## Rejected plan\n{}\n", summary(t));
            for (i, s) in m.slices.iter().enumerate() {
                let _ = write!(feedback, "{i}: {} [", s.name);
                for (k, f) in s.files.iter().enumerate() {
                    let _ = write!(feedback, "{}{f}", if k > 0 { ", " } else { "" });
                }
                let _ = writeln!(feedback, "] deps {:?}", s.deps.as_slice());
            }
            match m.rejection.as_deref().filter(|r| !r.trim().is_empty()) {
                Some(r) => {
                    let _ = write!(feedback, "\n## Reviewer feedback\n{r}\n");
                }
                None => {
                    feedback.push_str("\nThe reviewer gave no reason. Produce a revised plan.\n")
                }
            }
        }
        _ => {}
    }
}

/// `s` cut to at most `max` bytes on a character boundary, with an ellipsis when cut.
fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut n = max;
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    format!("{}…", &s[..n])
}

fn kill_turn(t: &Turn) {
    // pid 0 would be our own process group.
    if t.pid > 0 {
        let _ = kill_group(t.pid as i32, libc::SIGKILL);
    }
}

/// `$PATH` with the directory of this binary first, when the `dbot` CLI sits there (dev
/// builds, side-by-side installs): the lead calls `dbot` by name.
fn lead_path() -> Option<OsString> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    if !dir.join("dbot").is_file() {
        return None;
    }
    let rest = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(std::iter::once(dir).chain(std::env::split_paths(&rest))).ok()
}

fn name_ok(n: &str) -> Result<&str, String> {
    let n = n.trim();
    if n.is_empty() || n.len() > 200 {
        return Err("the workspace name must be 1-200 bytes".into());
    }
    Ok(n)
}

fn text_ok(t: &str, what: &str) -> Result<(), String> {
    if t.len() > MAX_TEXT {
        return Err(format!("{what} is longer than {} KiB", MAX_TEXT / 1024));
    }
    Ok(())
}

impl Actor {
    async fn send_inbox(
        &mut self,
        task: TaskId,
        from: &str,
        text: &str,
        files: &[Box<str>],
    ) -> Result<String, String> {
        let t = self.task(task)?;
        let session = t
            .session
            .filter(|_| !t.status.is_finished())
            .ok_or_else(|| format!("task {task} is not running"))?;
        text_ok(text, "the message")?;
        if text.trim().is_empty() && files.is_empty() {
            return Err("the message is empty".into());
        }
        let dir = self.paths.task_dir(task.mission(), task).join("inbox");
        if dir
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .any(u8::is_ascii_control)
        {
            return Err("the inbox path contains terminal control characters".into());
        }
        let (seq, name) = Batch::stage(&dir, files)
            .and_then(|b| b.publish(from, text))
            .map_err(|e| format!("inbox: {e}"))?;
        // Print-mode workers read their inbox between steps; their stdin is not a chat.
        if self.mission(task.mission())?.kind == MissionKind::Solo {
            return Ok(json!({"ok": true, "seq": seq}).to_string());
        }
        let path = dir.join(name);
        let note = format!(
            "[from {from}] Inbox message {seq:04}: read {} (attachments listed there are files in the same dir).",
            path.display()
        );
        self.backend.send(session, &note).await.map_err(|e| {
            format!("inbox message {seq:04} was saved, but notification failed: {e}")
        })?;
        Ok(json!({"ok": true, "seq": seq}).to_string())
    }
}

impl Actor {
    fn ws_idx(&self, w: WsId) -> Result<usize, String> {
        self.workspaces
            .binary_search_by_key(&w, |x| x.cfg.id)
            .map_err(|_| format!("no workspace {w}"))
    }

    fn ws_changed(&mut self, i: usize) {
        if self.subs.is_empty() {
            return;
        }
        let line = json!({ "t": "WorkspaceChanged", "workspace": &self.workspaces[i] });
        self.broadcast(line.to_string().into());
    }

    fn lead_busy(&mut self, i: usize) {
        if self.subs.is_empty() {
            return;
        }
        let w = &self.workspaces[i];
        let line = json!({
            "t": "LeadBusy",
            "workspace": w.cfg.id,
            "busy": w.turn.is_some(),
            "queued": w.queue.len(),
        });
        self.broadcast(line.to_string().into());
    }

    /// Appends to the workspace's chat.jsonl and tells subscribers.
    fn chat_line(&mut self, ws: WsId, role: &str, text: &str, mission: Option<MissionId>) {
        if let Err(e) = self.record_chat(ws, role, text, mission, &[]) {
            eprintln!("dbotd: workspace {ws}: chat log write failed: {e}");
        }
    }

    fn record_chat(
        &mut self,
        ws: WsId,
        role: &str,
        text: &str,
        mission: Option<MissionId>,
        files: &[Box<str>],
    ) -> io::Result<()> {
        let msg = ChatMsg {
            ts: workspace::now_ms(),
            role,
            text,
            mission,
            files,
        };
        workspace::append_chat(&self.paths, ws, &msg)?;
        if !self.subs.is_empty() {
            let line = json!({ "t": "Chat", "workspace": ws, "msg": msg });
            self.broadcast(line.to_string().into());
        }
        Ok(())
    }

    /// Phase changes of a workspace's missions show up in its chat as system lines.
    fn note_mission(&mut self, m: MissionId, ev: &Event) {
        let Ok(mi) = self.mission(m) else { return };
        let Some(ws) = mi.workspace else { return };
        if self.ws_idx(ws).is_err() {
            return;
        }
        if mi.kind == MissionKind::Solo && !matches!(ev, Event::MissionCreated { .. }) {
            return;
        }
        let text = match ev {
            Event::MissionCreated {
                kind: MissionKind::Solo,
                ..
            } => "실행 시작".to_owned(),
            Event::PhaseEntered {
                phase: Phase::PlanReview,
                ..
            } => "계획 승인 대기".to_owned(),
            Event::PhaseEntered {
                phase: Phase::Done, ..
            } => "완료".to_owned(),
            Event::PhaseEntered {
                phase: Phase::Blocked | Phase::Failed,
                ..
            } => {
                let why = mi
                    .tasks
                    .iter()
                    .rev()
                    .filter(|t| matches!(t.status, TaskStatus::Failed | TaskStatus::Blocked))
                    .find_map(|t| t.result.as_ref())
                    .map_or("", |r| &r.summary);
                format!("막힘 — {}", clip(why, 200))
            }
            Event::Cancelled { .. } => "취소됨".to_owned(),
            Event::AskRaised { question, .. } => format!("질문 — {}", clip(question, 200)),
            _ => return,
        };
        self.chat_line(ws, "system", &format!("mission m{m}: {text}"), Some(m));
    }

    #[allow(clippy::too_many_arguments)]
    async fn ws_create(
        &mut self,
        name: Box<str>,
        cwd: Box<str>,
        branch: Option<Box<str>>,
        notes: Box<str>,
        context_files: Vec<Box<str>>,
        lead_agent: Option<LeadAgent>,
        model: Option<Box<str>>,
        effort: Option<Effort>,
    ) -> Result<String, String> {
        let name = name_ok(&name)?;
        text_ok(&notes, "the notes")?;
        let model = model_ok(model.as_deref().unwrap_or(""))?;
        let dir = Path::new(&*cwd);
        if !dir.is_absolute() || !dir.is_dir() {
            return Err(format!(
                "cwd {cwd:?} is not an absolute path to an existing directory"
            ));
        }
        let id = WsId(self.next_ws);
        let (cwd, repo, branch) = match branch.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
            // Blocks the actor for the length of `git worktree add`.
            Some(b) => {
                let p = workspace::make_worktree(&self.paths, id, &cwd, b).await?;
                (p.to_string_lossy().into(), Some(cwd), Some(b.into()))
            }
            None => (cwd, None, None),
        };
        let cfg = Workspace {
            id,
            name: name.into(),
            cwd,
            repo,
            branch,
            notes,
            context_files,
            lead_agent: lead_agent.unwrap_or_default(),
            model: model.into(),
            effort: effort.unwrap_or_default(),
        };
        workspace::save(&self.paths, &cfg)
            .map_err(|e| format!("cannot save the workspace: {e}"))?;
        self.next_ws += 1;
        self.workspaces.push(WsState {
            cfg,
            turn: None,
            queue: VecDeque::new(),
        });
        let i = self.workspaces.len() - 1;
        self.ws_changed(i);
        Ok(json!({ "ok": true, "workspace": &self.workspaces[i] }).to_string())
    }

    #[allow(clippy::too_many_arguments)]
    fn ws_update(
        &mut self,
        id: WsId,
        name: Option<Box<str>>,
        notes: Option<Box<str>>,
        context_files: Option<Vec<Box<str>>>,
        lead_agent: Option<LeadAgent>,
        model: Option<Box<str>>,
        effort: Option<Effort>,
    ) -> Result<String, String> {
        let i = self.ws_idx(id)?;
        let mut cfg = self.workspaces[i].cfg.clone();
        if let Some(n) = name {
            cfg.name = name_ok(&n)?.into();
        }
        if let Some(n) = notes {
            text_ok(&n, "the notes")?;
            cfg.notes = n;
        }
        if let Some(f) = context_files {
            cfg.context_files = f;
        }
        if let Some(a) = lead_agent {
            cfg.lead_agent = a;
        }
        if let Some(m) = model {
            cfg.model = model_ok(&m)?.into();
        }
        if let Some(e) = effort {
            cfg.effort = e;
        }
        workspace::save(&self.paths, &cfg)
            .map_err(|e| format!("cannot save the workspace: {e}"))?;
        self.workspaces[i].cfg = cfg;
        self.ws_changed(i);
        Ok(json!({ "ok": true, "workspace": &self.workspaces[i] }).to_string())
    }

    /// Removes the workspace's chat and lead session, never its folder or worktree.
    fn ws_delete(&mut self, id: WsId) -> Result<String, String> {
        let i = self.ws_idx(id)?;
        if let Some(m) = self
            .missions
            .iter()
            .find(|m| m.workspace == Some(id) && !m.phase.is_terminal())
        {
            return Err(format!(
                "workspace {id} has a running mission (m{}); cancel it first",
                m.id
            ));
        }
        let w = self.workspaces.remove(i);
        if let Some(t) = &w.turn {
            kill_turn(t);
        }
        let _ = fs::remove_dir_all(self.paths.ws_dir(id));
        self.broadcast(
            json!({ "t": "WorkspaceDeleted", "id": id })
                .to_string()
                .into(),
        );
        let note = match &w.cfg.repo {
            Some(repo) => format!(
                "workspace {id} removed; its worktree is kept at {} (remove it with `git -C {repo} worktree remove`)",
                w.cfg.cwd
            ),
            None => format!("workspace {id} removed; {} is untouched", w.cfg.cwd),
        };
        Ok(json!({ "ok": true, "note": note }).to_string())
    }

    /// Starts a lead turn for `msg` if idle, else queues it (at most `MAX_QUEUE`).
    fn chat(&mut self, ws: WsId, mut text: Box<str>, files: &[Box<str>]) -> Result<String, String> {
        if text.trim().is_empty() && files.is_empty() {
            return Err("the message is empty".into());
        }
        if text.trim().len() != text.len() {
            text = text.trim().into();
        }
        text_ok(&text, "the message")?;
        let i = self.ws_idx(ws)?;
        let busy = self.workspaces[i].turn.is_some();
        if busy && self.workspaces[i].queue.len() >= lead::MAX_QUEUE {
            return Err(format!(
                "the lead is busy and {} messages are already waiting",
                lead::MAX_QUEUE
            ));
        }
        let mut msg = LeadMessage {
            text,
            files: Vec::new(),
        };
        let batch = if files.is_empty() {
            None
        } else {
            let dir = self.paths.ws_dir(ws).join("files");
            let batch = Batch::stage(&dir, files).map_err(|e| format!("chat attachment: {e}"))?;
            msg.files = batch.absolute_files(&dir);
            Some(batch)
        };
        self.record_chat(ws, "user", &msg.text, None, &msg.files)
            .map_err(|e| format!("chat log: {e}"))?;
        if let Some(batch) = batch {
            batch.keep();
        }
        if busy {
            let queue = &mut self.workspaces[i].queue;
            queue.push_back(msg);
            let queued = queue.len();
            self.lead_busy(i);
            return Ok(json!({ "ok": true, "queued": queued }).to_string());
        }
        if let Err(e) = self.start_turn(i, &msg) {
            self.chat_line(ws, "system", &format!("lead 시작 실패: {e}"), None);
            return Err(e);
        }
        Ok(json!({ "ok": true, "queued": 0 }).to_string())
    }

    /// Kills the running turn; queued messages still run after it.
    fn chat_stop(&mut self, ws: WsId) -> Result<String, String> {
        let i = self.ws_idx(ws)?;
        if let Some(t) = &mut self.workspaces[i].turn {
            t.stopped = true;
            kill_turn(t);
        }
        Ok(json!({ "ok": true }).to_string())
    }

    fn chat_history(&self, ws: WsId, limit: Option<usize>) -> Result<String, String> {
        self.ws_idx(ws)?;
        let lines = workspace::history(&self.paths, ws, limit.unwrap_or(200).min(500))
            .map_err(|e| e.to_string())?;
        Ok(format!(
            "{{\"ok\":true,\"messages\":[{}]}}",
            lines.join(",")
        ))
    }

    /// The workspace's missions for the lead's brief, newest first.
    fn missions_text(&self, ws: WsId) -> String {
        let mut s = String::new();
        for m in self
            .missions
            .iter()
            .rev()
            .filter(|m| m.workspace == Some(ws))
            .take(20)
        {
            let _ = writeln!(s, "m{} [{:?}] {}", m.id, m.phase, clip(&m.title, 100));
        }
        s
    }

    /// Spawns one lead turn for `msg`; the workspace must be idle.
    fn start_turn(&mut self, i: usize, msg: &LeadMessage) -> Result<(), String> {
        let ws = self.workspaces[i].cfg.clone();
        let lead_dir = self.paths.ws_dir(ws.id).join("lead");
        let io = |e: io::Error| format!("lead dir {}: {e}", lead_dir.display());
        fs::create_dir_all(&lead_dir).map_err(io)?;
        let brief = lead::brief(&ws, &self.missions_text(ws.id));
        fs::write(lead_dir.join("brief.md"), &brief).map_err(io)?;
        let history = if ws.lead_agent == LeadAgent::Codex && self.cfg.lead_cmd.is_none() {
            workspace::history(&self.paths, ws.id, 21).unwrap_or_default()
        } else {
            Vec::new()
        };
        let cmd = lead::command(
            &self.cfg, &ws, &lead_dir, &brief, &history, &msg.text, &msg.files,
        )
        .map_err(|e| e.to_string())?;
        let mut env: Vec<(&str, OsString)> = vec![("DBOT_WORKSPACE", ws.id.to_string().into())];
        if !msg.files.is_empty() && self.cfg.lead_cmd.is_some() {
            env.push(("DBOT_LEAD_FILES", json!(msg.files).to_string().into()));
        }
        if let Some(p) = &self.lead_path {
            env.push(("PATH", p.clone()));
        }
        let stderr = lead_dir.join("stderr.log");
        let child = lead::spawn(&cmd.argv, Path::new(&*ws.cwd), &env, &stderr)
            .map_err(|e| format!("cannot start `{}`: {e}", cmd.argv[0]))?;
        let pid = child.id().unwrap_or(0);
        let limit = Duration::from_secs(self.cfg.lead_timeout_secs);
        tokio::task::spawn_local(lead::collect(
            child,
            ws.id,
            limit,
            stderr,
            self.lead_tx.clone(),
        ));
        self.workspaces[i].turn = Some(Turn {
            pid,
            stopped: false,
            mission: None,
            claude_id: cmd.new_claude_id,
        });
        self.lead_busy(i);
        Ok(())
    }

    fn lead_done(&mut self, d: Done) {
        let ws = d.ws;
        let Ok(i) = self.ws_idx(ws) else { return };
        let Some(turn) = self.workspaces[i].turn.take_if(|t| t.pid == d.pid) else {
            return;
        };
        match d.outcome {
            Outcome::Reply(text) => {
                if let Some(id) = &turn.claude_id
                    && let Err(e) = fs::write(self.paths.ws_dir(ws).join("lead/claude.id"), id)
                {
                    eprintln!("dbotd: workspace {ws}: cannot save the claude session id: {e}");
                }
                let text = if text.is_empty() {
                    "(빈 응답)"
                } else {
                    text.as_str()
                };
                self.chat_line(ws, "lead", text, turn.mission);
            }
            Outcome::Failed(_) if turn.stopped => self.chat_line(ws, "system", "중단됨", None),
            Outcome::Failed(e) => self.chat_line(ws, "system", &format!("lead 실패: {e}"), None),
            Outcome::Timeout => {
                let msg = format!("lead 시간 초과 ({}초), 중단됨", self.cfg.lead_timeout_secs);
                self.chat_line(ws, "system", &msg, None);
            }
        }
        // Next queued message; one that cannot start is reported and skipped.
        while let Some(next) = self.workspaces[i].queue.pop_front() {
            match self.start_turn(i, &next) {
                Ok(()) => return,
                Err(e) => self.chat_line(ws, "system", &format!("lead 시작 실패: {e}"), None),
            }
        }
        self.lead_busy(i);
    }

    fn kill_leads(&self) {
        self.workspaces
            .iter()
            .filter_map(|w| w.turn.as_ref())
            .for_each(kill_turn);
    }

    /// Cached for `usage::CACHE_SECS`; concurrent requests share one fetch. The reply is
    /// sent when the fetch ends, so the actor never waits on `omp`.
    fn usage(&mut self, refresh: bool, reply: oneshot::Sender<Reply>) {
        if !refresh
            && let Some((at, line)) = &self.usage_cache
            && at.elapsed() < Duration::from_secs(usage::CACHE_SECS)
        {
            let _ = reply.send(Reply::Line(line.clone()));
            return;
        }
        self.usage_waiters.push(reply);
        if self.usage_waiters.len() == 1 {
            let argv = self.cfg.usage_cmd.clone();
            let tx = self.usage_tx.clone();
            tokio::task::spawn_local(async move {
                let _ = tx.send(usage::fetch(&argv).await).await;
            });
        }
    }

    fn usage_done(&mut self, r: Result<Vec<usage::Item>, String>) {
        let line = match r {
            Ok(items) => {
                let line = json!({ "ok": true, "fetched_at": workspace::now_ms(), "items": items })
                    .to_string();
                self.usage_cache = Some((Instant::now(), line.clone()));
                line
            }
            // Not cached: the next request tries again.
            Err(e) => ipc::error_line(e),
        };
        for w in self.usage_waiters.drain(..) {
            let _ = w.send(Reply::Line(line.clone()));
        }
    }

    /// Like `usage`: cached for `models::CACHE_SECS`, one fetch shared by concurrent
    /// requests, answered when the fetch ends.
    fn models(&mut self, refresh: bool, reply: oneshot::Sender<Reply>) {
        if !refresh
            && let Some((at, line)) = &self.models_cache
            && at.elapsed() < Duration::from_secs(models::CACHE_SECS)
        {
            let _ = reply.send(Reply::Line(line.clone()));
            return;
        }
        self.models_waiters.push(reply);
        if self.models_waiters.len() == 1 {
            let argv = self.cfg.models_cmd.clone();
            let tx = self.models_tx.clone();
            tokio::task::spawn_local(async move {
                let _ = tx.send(models::fetch(&argv).await).await;
            });
        }
    }

    fn models_done(&mut self, r: Result<Vec<models::Model>, String>) {
        let line = match r {
            Ok(list) => {
                let line = json!({ "ok": true, "fetched_at": workspace::now_ms(), "models": list })
                    .to_string();
                self.models_cache = Some((Instant::now(), line.clone()));
                line
            }
            // Not cached: the next request tries again.
            Err(e) => ipc::error_line(e),
        };
        for w in self.models_waiters.drain(..) {
            let _ = w.send(Reply::Line(line.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::BackendChoice;
    use tokio::io::AsyncWriteExt;

    fn test_actor(paths: Paths) -> Actor {
        Actor::new(
            Config {
                backend: BackendChoice::Pty,
                ..Config::default()
            },
            paths,
            mpsc::channel(1).0,
            mpsc::channel(1).0,
            mpsc::channel(1).0,
            mpsc::channel(1).0,
        )
        .unwrap()
    }

    fn add_running_solo(actor: &mut Actor, started: Instant) -> TaskId {
        let id = MissionId(0);
        let task = TaskId::new(id, 0);
        let mut mission = Mission::new(id, actor.policy);
        mission.kind = MissionKind::Solo;
        mission.phase = Phase::Impl;
        mission.apply_event(&Event::TaskQueued {
            task,
            mission: id,
            role: Role::Impl,
            slice: None,
        });
        mission.apply_event(&Event::TaskStarted {
            task,
            session: SessionId(0),
            backend: BackendKind::Pty,
            handle: None,
        });
        actor.missions.push(mission);
        actor.running.push(Run {
            task,
            session: SessionId(0),
            started,
            nudged: None,
            stalled: false,
            dead: None,
            carry: Vec::new(),
            limited: false,
        });
        task
    }

    #[tokio::test]
    async fn active_task_arms_timeout_and_expiry_disarms_it() {
        for (action, expected) in [
            (TimeoutAction::Mark, TaskStatus::Stalled),
            (TimeoutAction::Kill, TaskStatus::Blocked),
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut actor = test_actor(Paths::under(root.path()));
            actor.cfg.task_timeout_min = 1;
            actor.cfg.timeout_action = action;
            assert!(actor.next_timeout().is_none());

            let started = Instant::now() - Duration::from_secs(61);
            let task = add_running_solo(&mut actor, started);
            let deadline = actor.next_timeout().expect("running task must arm timeout");
            assert_eq!(deadline.into_std() - started, Duration::from_secs(60));
            tokio::time::sleep_until(deadline).await;
            actor.check_timeouts().await;

            assert_eq!(actor.task(task).unwrap().status, expected);
            assert!(actor.next_timeout().is_none());
        }
    }

    #[tokio::test]
    async fn disconnected_wait_is_released_without_finishing_the_run() {
        let root = tempfile::tempdir().unwrap();
        let mut actor = test_actor(Paths::under(root.path()));
        add_running_solo(&mut actor, Instant::now());

        let (server, mut client) = UnixStream::pair().unwrap();
        let (tx, mut rx) = mpsc::channel(1);
        tokio::join!(ipc::serve(server, tx), async {
            client
                .write_all(b"{\"op\":\"wait\",\"ids\":[0]}\n")
                .await
                .unwrap();
            actor.call(rx.recv().await.unwrap()).await;
            assert_eq!(actor.run_waiters.len(), 1);
            drop(client);
            let cleanup = tokio::time::timeout(Duration::from_millis(250), rx.recv())
                .await
                .expect("disconnect must wake the actor")
                .unwrap();
            actor.call(cleanup).await;
            assert!(actor.run_waiters.is_empty());
            assert_eq!(actor.missions[0].phase, Phase::Impl);
        });
    }

    /// Writes a mission log as the engine would: created, then in `phase`, at `ts`.
    fn seed(paths: &Paths, id: u32, ts: u64, phase: Phase) {
        let m = MissionId(id);
        let dir = paths.mission_dir(m);
        fs::create_dir_all(dir.join("tasks/0")).unwrap();
        fs::write(dir.join("tasks/0/tail.txt"), "worker log").unwrap();
        let mut log = String::new();
        for ev in [
            Event::MissionCreated {
                id: m,
                title: format!("mission {id}").into(),
                cwd: "/tmp".into(),
                workspace: None,
                kind: MissionKind::Full,
                solo: None,
                origin: None,
                mcp: Vec::new(),
                skills: Vec::new(),
                review_agent: None,
                review_model: None,
            },
            Event::PhaseEntered {
                mission: m,
                phase,
                round: 0,
            },
        ] {
            let json = serde_json::to_string(&ev).unwrap();
            log.push_str(&format!("{{\"ts\":{ts},{}\n", &json[1..]));
        }
        fs::write(dir.join("events.jsonl"), log).unwrap();
    }

    fn ids(missions: Vec<&Mission>) -> Vec<u32> {
        missions.into_iter().map(|m| m.id.0).collect()
    }

    fn listed(actor: &Actor) -> Vec<u32> {
        ids(actor.missions.iter().filter(|m| !m.archived).collect())
    }

    #[tokio::test]
    async fn remove_is_rejected_unless_the_mission_finished() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        seed(&paths, 0, 100, Phase::Impl);
        seed(&paths, 1, 200, Phase::Blocked);
        seed(&paths, 2, 300, Phase::Done);
        let mut actor = test_actor(paths);
        for id in [0, 1] {
            let req = Req::Remove {
                missions: vec![MissionId(2), MissionId(id)],
            };
            let err = actor.handle(req).await.unwrap_err();
            assert!(err.contains(&format!("mission {id} is")), "{err}");
        }
        // Rejected as a whole: the finished mission was not touched either.
        assert_eq!(listed(&actor), [0, 1, 2]);
        let req = Req::Remove {
            missions: vec![MissionId(2)],
        };
        actor.handle(req).await.unwrap();
        assert_eq!(listed(&actor), [0, 1]);
        assert_eq!(ids(actor.history()), [2]);
        // Read-only once in history, and not removable twice.
        let req = Req::Remove {
            missions: vec![MissionId(2)],
        };
        assert!(actor.handle(req).await.is_err());
    }

    fn attach(id: &str, pid: u32) -> Req {
        Req::SessionAttach {
            harness: "omp".into(),
            id: id.into(),
            cwd: "/tmp".into(),
            title: None,
            pid: Some(pid),
        }
    }

    fn sessions_of(actor: &Actor) -> serde_json::Value {
        serde_json::from_str::<serde_json::Value>(&actor.snapshot()).unwrap()["sessions"].clone()
    }

    #[tokio::test]
    async fn sessions_attach_detach_expire_and_count_runs_of_their_missions() {
        let root = tempfile::tempdir().unwrap();
        let mut actor = test_actor(Paths::under(root.path()));
        let me = std::process::id();
        // A reaped child's pid is gone.
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let gone = child.id();
        child.wait().unwrap();

        let value = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap();
        let reply = actor.handle(attach("omp-1", me)).await.unwrap();
        assert_eq!(value(&reply)["runs"], 0);
        let again = actor.handle(attach("omp-1", me)).await.unwrap();
        assert!(again.contains("\"ok\":true"));
        assert_eq!(sessions_of(&actor).as_array().unwrap().len(), 1);

        let create = |origin: Option<&str>| Req::Create {
            title: "t".into(),
            cwd: Some(root.path().to_str().unwrap().into()),
            isolate: false,
            workspace: None,
            origin: origin.map(Into::into),
            agent: None,
            model: None,
            mcp: Vec::new(),
            skills: Vec::new(),
            review_agent: None,
            review_model: None,
        };
        actor.handle(create(Some("omp-1"))).await.unwrap();
        actor.handle(create(None)).await.unwrap();
        let reply = actor.handle(attach("omp-1", me)).await.unwrap();
        assert_eq!(value(&reply)["runs"], 1);
        let snap: serde_json::Value = serde_json::from_str(&actor.snapshot()).unwrap();
        assert_eq!(snap["sessions"][0]["runs"], 1);
        assert_eq!(snap["missions"][0]["origin"], "omp-1");
        assert!(snap["missions"][1]["origin"].is_null());

        // Dead process: dropped without any poll, on the next read.
        actor.handle(attach("omp-dead", gone)).await.ok();
        assert_eq!(sessions_of(&actor).as_array().unwrap().len(), 1);

        actor
            .handle(Req::SessionDetach { id: "omp-1".into() })
            .await
            .unwrap();
        assert!(sessions_of(&actor).as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn sixth_finished_mission_archives_the_oldest_finished_one() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        // Mission 3 finished first although it has not the lowest id; 6 and 7 never
        // finished and must stay whatever their age.
        for (id, ts) in [(0, 500), (1, 600), (2, 700), (3, 100), (4, 800), (5, 900)] {
            seed(&paths, id, ts, Phase::Done);
        }
        seed(&paths, 6, 1, Phase::Impl);
        seed(&paths, 7, 2, Phase::Blocked);
        let mut actor = test_actor(paths);
        actor.trim();
        assert_eq!(listed(&actor), [0, 1, 2, 4, 5, 6, 7]);
        assert_eq!(ids(actor.history()), [3]);
        // The state is persisted: a restart sees the same split.
        let again = test_actor(actor.paths.clone());
        assert_eq!(listed(&again), [0, 1, 2, 4, 5, 6, 7]);
        assert_eq!(ids(again.history()), [3]);
    }

    #[tokio::test]
    async fn history_over_the_limit_deletes_the_oldest_with_its_files() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        // Migration of 36 finished missions: 5 stay listed, 30 fill the history, and the
        // oldest of all (it has the highest id) is deleted.
        for id in 0..35 {
            seed(&paths, id, 1000 + u64::from(id), Phase::Done);
        }
        seed(&paths, 35, 1, Phase::Done);
        let mut actor = test_actor(paths.clone());
        actor.recover().await;
        assert_eq!(listed(&actor), [30, 31, 32, 33, 34]);
        assert_eq!(ids(actor.history()), (0..30).rev().collect::<Vec<_>>());
        assert!(!paths.mission_dir(MissionId(35)).exists());
        assert!(
            paths
                .mission_dir(MissionId(29))
                .join("tasks/0/tail.txt")
                .exists()
        );

        // A 31st history entry deletes the oldest one: files and all.
        let req = Req::Remove {
            missions: vec![MissionId(34)],
        };
        actor.handle(req).await.unwrap();
        assert_eq!(
            ids(actor.history()),
            [34].into_iter().chain((1..30).rev()).collect::<Vec<_>>()
        );
        assert!(!paths.mission_dir(MissionId(0)).exists());
        assert!(paths.mission_dir(MissionId(1)).exists());

        // Ids are never reused: 35 was deleted, yet it is the next one after a restart.
        drop(actor);
        let again = test_actor(paths);
        assert_eq!(again.next_id().unwrap(), MissionId(36));
    }
}
