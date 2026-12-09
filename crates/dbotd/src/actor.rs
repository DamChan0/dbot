//! The one actor that owns all mission state. Backends, the file watcher and IPC
//! connections reach it only through channels (current_thread runtime, no shared locks).

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use dbot_core::mission::{Effect, Input, Mission, Policy, TaskInfo};
use dbot_core::{
    BackendKind, Event, MissionId, Phase, ResultStatus, Role, SessionId, Slice, TaskId, TaskStatus,
    WorkerResult,
};
use serde::Serialize;
use serde_json::json;
use smallvec::SmallVec;
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;

use crate::backend::{Backend, BackendMsg, SpawnSpec};
use crate::config::{Config, TimeoutAction};
use crate::ipc::{self, Call, Reply, Req};
use crate::paths::Paths;
use crate::prompt::{self, PromptCtx};
use crate::store::Store;
use crate::watch::{self, WatchMsg};

/// Longest accepted mission title (it is copied into every prompt).
const MAX_TITLE: usize = 16 * 1024;
/// Times a worker is asked to rewrite an unparseable result.json before its task fails.
const MAX_REWRITES: u8 = 2;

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
    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    let mut actor = Actor::new(cfg, paths, backend_tx)?;
    eprintln!(
        "dbotd: listening on {} (backend {:?}, impl agent {}, review agent {}, {} missions restored)",
        actor.paths.socket.display(),
        actor.backend.kind(),
        actor.cfg.impl_agent,
        actor.cfg.review_agent,
        actor.missions.len()
    );
    actor.recover().await;
    let mut tick = tokio::time::interval(Duration::from_secs(60));
    loop {
        tokio::select! {
            r = listener.accept() => {
                if let Ok((s, _)) = r {
                    tokio::task::spawn_local(ipc::serve(s, call_tx.clone()));
                }
            }
            Some(c) = call_rx.recv() => actor.call(c).await,
            Some(w) = watch_rx.recv() => actor.watch(w).await,
            Some(b) = backend_rx.recv() => actor.backend_msg(b).await,
            _ = tick.tick() => actor.check_timeouts().await,
            _ = term.recv() => break,
            _ = int.recv() => break,
        }
    }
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

fn blocked(msg: String) -> WorkerResult {
    WorkerResult {
        status: ResultStatus::Blocked,
        ..WorkerResult::failed(msg)
    }
}

#[derive(Serialize)]
struct Snapshot<'a> {
    backend: BackendKind,
    missions: &'a [Mission],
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

/// Subscribers get at most one `{"activity":<session>}` line per session per period.
const ACTIVITY_EVERY: Duration = Duration::from_secs(1);

struct Actor {
    cfg: Config,
    paths: Paths,
    policy: Policy,
    /// Sorted by id.
    missions: Vec<Mission>,
    store: Store,
    backend: Backend,
    backend_tx: mpsc::Sender<BackendMsg>,
    /// Latest task per `SessionId`.
    session_task: Vec<Option<TaskId>>,
    next_session: u32,
    /// Started tasks still waiting for a result, for the timeout check.
    running: Vec<(TaskId, Instant)>,
    subs: Vec<mpsc::Sender<Rc<str>>>,
    /// Last activity broadcast per `SessionId`.
    activity: Vec<Option<Instant>>,
    inputs: VecDeque<(MissionId, Input)>,
    effects: Vec<Effect>,
    /// Rewrite requests sent per task for an unparseable result.json.
    rewrites: SmallVec<[(TaskId, u8); 2]>,
    /// Problems stopping sessions during the current request (cancel reports them).
    warnings: Vec<String>,
}

impl Actor {
    fn new(cfg: Config, paths: Paths, backend_tx: mpsc::Sender<BackendMsg>) -> io::Result<Self> {
        let policy = cfg.policy();
        let mut backend = Backend::detect(&cfg, &paths);
        let mut missions = Vec::new();
        let mut next_session = 0;
        for (id, events) in Store::replay(&paths)? {
            let mut m = Mission::new(id, policy);
            for ev in &events {
                m.apply_event(ev);
            }
            m.finish_replay();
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
        Ok(Actor {
            backend,
            store: Store::new(&paths),
            cfg,
            paths,
            policy,
            missions,
            backend_tx,
            session_task: Vec::new(),
            next_session,
            running: Vec::new(),
            subs: Vec::new(),
            activity: Vec::new(),
            inputs: VecDeque::new(),
            effects: Vec::new(),
            rewrites: SmallVec::new(),
            warnings: Vec::new(),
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
        for m in self.missions.iter().filter(|m| !m.phase.is_terminal()) {
            for t in m.tasks.iter().filter(|t| t.status == TaskStatus::Stalled) {
                let Ok(bytes) = fs::read(self.paths.task_dir(m.id, t.id).join("result.json"))
                else {
                    continue;
                };
                let r = serde_json::from_slice(&bytes)
                    .unwrap_or_else(|e| WorkerResult::failed(format!("bad result: {e}")));
                self.inputs.push_back((m.id, Input::TaskFinished(t.id, r)));
            }
        }
        self.pump().await;
    }

    /// Persists and broadcasts an event already applied to its mission.
    fn record(&mut self, m: MissionId, ev: &Event) {
        if let Err(e) = self.store.append(m, ev) {
            eprintln!("dbotd: mission {m}: event log write failed: {e}");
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
        if let Some(i) = self.idx(m) {
            self.missions[i].apply_event(&ev);
        }
        self.record(m, &ev);
    }

    async fn pump(&mut self) {
        while let Some((m, input)) = self.inputs.pop_front() {
            let Some(i) = self.idx(m) else { continue };
            let mut out = std::mem::take(&mut self.effects);
            self.missions[i].apply(input, &mut out);
            let mut ended = false;
            let mut idle: SmallVec<[SessionId; 2]> = SmallVec::new();
            for eff in out.drain(..) {
                match eff {
                    Effect::Emit(ev) => {
                        match &ev {
                            Event::TaskFinished { task, .. } | Event::TaskRetried { task } => {
                                self.running.retain(|(t, _)| t != task);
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
                                phase: Phase::Done | Phase::Blocked,
                                ..
                            } => ended = true,
                            _ => {}
                        }
                        self.record(m, &ev);
                    }
                    Effect::Spawn {
                        task,
                        role,
                        slice,
                        resume,
                    } => self.spawn_task(task, role, slice, resume).await,
                    Effect::NeedApproval => {
                        eprintln!("dbotd: mission {m}: plan ready, run `dbot approve {m}`")
                    }
                }
            }
            self.effects = out;
            // Idle agents hold memory; Orca tabs stay for the user to read.
            if self.backend.kind() == BackendKind::Pty {
                for s in idle {
                    if let Err(e) = self.backend.stop(s).await {
                        self.warn(format!("stopping session {s}: {e}"));
                    }
                }
            }
            if ended {
                self.reap(m).await;
            }
        }
    }

    /// The mission just ended. Done: free its sessions. Blocked: stop workers still
    /// running (their results would be ignored) and, on PTY, the idle ones; their output
    /// stays for `tail`. Cancelled: stop everything. Orca tabs of finished work stay open.
    async fn reap(&mut self, m: MissionId) {
        let Some(i) = self.idx(m) else { return };
        let mi = &self.missions[i];
        let pty = self.backend.kind() == BackendKind::Pty;
        let done = mi.phase == Phase::Done;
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
            let r = blocked("stopped: the mission is blocked".into());
            self.emit(m, Event::TaskFinished { task: t, result: r });
        }
        self.running.retain(|(t, _)| t.mission() != m);
        self.rewrites.retain(|(t, _)| t.mission() != m);
        self.store.close(m);
        for s in sessions {
            let r = if done {
                self.backend.release(s)
            } else {
                self.backend.stop(s).await
            };
            if let Err(e) = r {
                self.warn(format!("stopping session {s}: {e}"));
            }
        }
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
        let agent = self.cfg.agent_for(role);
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
                let env = [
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
                let mut title = format!("dbot m{m} {}", role.as_str());
                if let Some(sl) = slice {
                    let _ = write!(title, " #{sl}");
                }
                // The prompt stays in its file: argv is visible in `ps` and size-limited.
                let instruction = format!("Read {} and follow it exactly.", prompt_file.display());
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
        let si = session.0 as usize;
        if self.session_task.len() <= si {
            self.session_task.resize(si + 1, None);
        }
        self.session_task[si] = Some(task);
        self.running.push((task, Instant::now()));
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
            WatchMsg::Result(m, t, r) => self.finished(m, t, r).await,
            WatchMsg::BadResult(m, t, e) => self.bad_result(m, t, e).await,
            WatchMsg::Ask(m, t, question) => {
                if self.mission(m).is_ok_and(|x| x.task(t).is_some()) {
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
            }
            BackendMsg::Exited(s, how) => {
                self.backend.exited(s);
                let Some(t) = self.session_task.get(s.0 as usize).copied().flatten() else {
                    return;
                };
                let m = t.mission();
                let open = self.task(t).is_ok_and(|t| !t.status.is_finished());
                let dir = self.paths.task_dir(m, t);
                // A worker that renamed result.json before exiting is handled by the watcher.
                if open && !dir.join("result.json").exists() {
                    let mut msg = format!("worker {how} without writing result.json");
                    if dir.join("result.bad.json").exists() {
                        msg.push_str(" (its last one was invalid)");
                    }
                    self.finished(m, t, blocked(msg)).await;
                }
            }
        }
    }

    /// Over the limit: marked stalled, or with `timeout_action = "kill"` stopped and blocked.
    async fn check_timeouts(&mut self) {
        let min = self.cfg.task_timeout_min;
        let limit = Duration::from_secs(u64::from(min) * 60);
        let mut over: SmallVec<[TaskId; 4]> = SmallVec::new();
        self.running.retain(|&(t, at)| {
            let late = at.elapsed() > limit;
            if late {
                over.push(t);
            }
            !late
        });
        for t in over {
            let m = t.mission();
            if self.cfg.timeout_action == TimeoutAction::Mark {
                eprintln!("dbotd: task {t} stalled (> {min} min)");
                self.emit(m, Event::TaskStalled { task: t });
                continue;
            }
            eprintln!("dbotd: task {t} timed out (> {min} min), stopping it");
            let session = self.task(t).ok().and_then(|x| x.session);
            // Finished first, so the worker's exit is not reported as a crash.
            let r = blocked(format!("timed out after {min} min; stopped"));
            self.finished(m, t, r).await;
            if let Some(s) = session
                && let Err(e) = self.backend.stop(s).await
            {
                self.warn(format!("stopping session {s}: {e}"));
            }
        }
    }

    fn snapshot(&self) -> String {
        serde_json::to_string(&Snapshot {
            backend: self.backend.kind(),
            missions: &self.missions,
        })
        .unwrap_or_else(ipc::error_line)
    }

    async fn call(&mut self, Call { req, reply }: Call) {
        let r = if let Req::Subscribe = req {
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
            Req::Create {
                title,
                cwd,
                isolate,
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
                let id = MissionId(self.missions.last().map_or(0, |m| m.id.0 + 1));
                if id.0 > MissionId::MAX {
                    return Err("mission id space exhausted".into());
                }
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
                self.missions.push(Mission::new(id, self.policy));
                self.emit(id, Event::MissionCreated { id, title, cwd });
                self.inputs.push_back((id, Input::Start));
                self.pump().await;
                Ok(json!({ "ok": true, "mission": id }).to_string())
            }
            Req::Snapshot | Req::Subscribe => Ok(self.snapshot()),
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
            Req::Retry { task } => {
                let t = self.task(task)?;
                let mi = self.mission(task.mission())?;
                mi.check_retry(task)
                    .map_err(|e| format!("cannot retry task {task}: {e}"))?;
                // A still-running attempt is stopped; its late result is then ignored.
                let old = t.session.filter(|_| !t.status.is_finished());
                if let Some(s) = old
                    && let Err(e) = self.backend.stop(s).await
                {
                    self.warn(format!("stopping session {s}: {e}"));
                }
                self.inputs.push_back((task.mission(), Input::Retry(task)));
                self.pump().await;
                Ok(json!({ "ok": true, "warnings": self.warnings }).to_string())
            }
            Req::Cancel { mission } => {
                let mi = self.mission(mission)?;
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
                let s = t
                    .session
                    .ok_or_else(|| format!("task {task} has no session"))?;
                self.backend
                    .send(s, &text)
                    .await
                    .map_err(|e| e.to_string())?;
                let dir = self.paths.task_dir(task.mission(), task);
                let _ = fs::rename(dir.join("ask.json"), dir.join("ask.answered.json"));
                self.emit(task.mission(), Event::Answered { task });
                Ok(ok())
            }
            Req::Tail { session } => {
                let mut raw = Vec::new();
                self.backend
                    .tail(session, &mut raw)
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
        t.result.as_ref().map_or("", |r| &r.summary)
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
