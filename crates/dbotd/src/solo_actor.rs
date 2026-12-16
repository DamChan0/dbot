use std::collections::BTreeMap;
use std::io::Read as _;

use dbot_core::{MissionKind, Solo, Todo};

use super::*;
use crate::ipc::RunRequest;
use crate::solo::{self, Worker, worker_dir};

#[derive(Serialize)]
struct Settled {
    id: MissionId,
    cancelled: bool,
    result: WorkerResult,
    /// Set when the run stopped on a usage limit: what to retry with.
    #[serde(skip_serializing_if = "Option::is_none")]
    usage_limit: Option<Box<dbot_core::UsageLimit>>,
}

impl Settled {
    fn from_mission(m: &Mission) -> Self {
        let latest = |role| {
            m.tasks
                .iter()
                .rev()
                .find(|t| t.role == role)
                .and_then(|t| t.result.as_ref())
        };
        let implementation = latest(Role::Impl);
        let verification = latest(Role::QaVerify);
        let result = if m.cancelled {
            solo::blocked("cancelled")
        } else if let Some(implementation) = implementation {
            let mut result = implementation.clone();
            if let Some(qa) = verification {
                if qa.status != ResultStatus::Done {
                    result.status = qa.status;
                    result.summary.clone_from(&qa.summary);
                    result.blockers.extend_from_slice(&qa.blockers);
                }
                let check = if qa.verification.is_empty() {
                    &qa.summary
                } else {
                    &qa.verification
                };
                if !check.is_empty() {
                    result.verification = if result.verification.is_empty() {
                        check.clone()
                    } else {
                        format!("{}\n{}", result.verification, check).into()
                    };
                }
            }
            result
        } else {
            solo::blocked("no worker result")
        };
        Self {
            id: m.id,
            cancelled: m.cancelled,
            result,
            usage_limit: m.tasks.last().and_then(|t| t.usage_limit.clone()),
        }
    }
}

pub(super) struct Waiter {
    // A terminal result stays collected even if that run is retried while another is pending.
    runs: Vec<(MissionId, Option<Settled>)>,
    reply: oneshot::Sender<Reply>,
}

impl Waiter {
    pub(super) fn is_closed(&self) -> bool {
        self.reply.is_closed()
    }

    fn ready(&self) -> bool {
        self.runs.iter().all(|(_, r)| r.is_some())
    }

    fn send(self) {
        let runs: Vec<_> = self.runs.into_iter().filter_map(|(_, r)| r).collect();
        let _ = self
            .reply
            .send(Reply::Line(json!({"ok": true, "runs": runs}).to_string()));
    }
}

impl Actor {
    pub(super) async fn create_run(&mut self, req: RunRequest) -> Result<String, String> {
        if req.title.trim().is_empty() || req.title.len() > MAX_TITLE {
            return Err(
                "the task must be nonempty and at most 16 KiB; use @spec.md for longer tasks"
                    .into(),
            );
        }
        for &dep in &req.after {
            self.mission(dep)?;
        }
        let wi = req.workspace.map(|id| self.ws_idx(id)).transpose()?;
        let cwd = req
            .cwd
            .or_else(|| wi.map(|i| self.workspaces[i].cfg.cwd.clone()))
            .ok_or("cwd is required (or a workspace to take it from)")?;
        let source = Path::new(&*cwd);
        if !source.is_absolute() || !source.is_dir() {
            return Err(format!(
                "cwd {cwd:?} is not an absolute path to an existing directory"
            ));
        }
        let origin: Box<str> = source
            .canonicalize()
            .map_err(|e| e.to_string())?
            .into_os_string()
            .into_string()
            .map_err(|_| "cwd must be UTF-8")?
            .into();
        let workspace = req.workspace.or_else(|| {
            self.workspaces
                .iter()
                .find(|w| w.cfg.cwd == origin)
                .map(|w| w.cfg.id)
        });
        let named = req.worker.as_deref().map(|name| {
            if !solo::valid_name(name) {
                return Err("worker names must start with an ASCII letter or digit and contain only letters, digits, '-' or '_' (max 64 bytes)".to_owned());
            }
            let dir = worker_dir(&self.paths.state, name);
            let w = Worker::read(&dir).map_err(|e| format!("reading worker {name}: {e}"))?;
            Ok((dir, w))
        }).transpose()?;
        let existing = named.as_ref().and_then(|(_, w)| w.as_ref());
        let explicit_agent = req.agent.map(LeadAgent::cli);
        let agent = if self.cfg.impl_agent.as_ref() == "fake" {
            "fake"
        } else {
            explicit_agent
                .or_else(|| existing.map(|w| &*w.agent))
                .unwrap_or(&self.cfg.impl_agent)
        };
        if self.cfg.agent_cmd(agent, Role::Impl).is_none() {
            return Err(format!("unknown or empty agent command {agent:?}"));
        }
        if named.is_some() && !matches!(agent, "omp" | "claude" | "codex" | "fake") {
            return Err(format!("named workers do not support agent {agent:?}"));
        }
        let mcp = crate::optin::normalize("MCP server", req.mcp)?;
        let skills = crate::optin::normalize("skill", req.skills)?;
        crate::optin::check(&self.paths.home, &[agent], &mcp, &skills)?;
        let requested_model = req
            .model
            .as_deref()
            .or_else(|| req.difficulty.and_then(|d| self.cfg.routing.model(d)));
        let model = model_ok(
            requested_model
                .or_else(|| existing.map(|w| &*w.model))
                .or_else(|| {
                    (agent == &*self.cfg.impl_agent)
                        .then_some(self.cfg.impl_model.as_deref())
                        .flatten()
                })
                .unwrap_or(""),
        )?;
        if let Some(w) = existing {
            if w.agent.as_ref() != agent || w.model.as_ref() != model {
                return Err("the named worker already has a different agent or model".into());
            }
            if (w.origin != origin && w.cwd != origin) || req.worktree {
                return Err("the named worker already has a working directory; use its original --cwd and omit --worktree".into());
            }
        }
        if req.name.is_some() && !req.worktree {
            return Err("--name requires --worktree new".into());
        }
        let id = self.next_id()?;
        let mission_dir = self.paths.mission_dir(id);
        fs::create_dir_all(mission_dir.join("tasks")).map_err(|e| e.to_string())?;
        let inbox = mission_dir.join("inbox");
        let batch = if req.files.is_empty() {
            None
        } else {
            Some(Batch::stage(&inbox, &req.files).map_err(|e| format!("attachments: {e}"))?)
        };
        let cwd = if let Some(w) = existing {
            w.cwd.clone()
        } else if req.worktree {
            let branch = req.name.unwrap_or_else(|| format!("dbot-run-{id}").into());
            let path = workspace::make_run_worktree(&self.paths, id, &origin, &branch).await?;
            path.to_string_lossy().into_owned().into()
        } else {
            origin.clone()
        };
        if let Some((dir, None)) = &named {
            Worker {
                agent: agent.into(),
                model: model.into(),
                origin,
                cwd: cwd.clone(),
                session: None,
            }
            .save(dir)
            .map_err(|e| format!("saving worker: {e}"))?;
        }
        let files = batch.map_or_else(Vec::new, |b| {
            let files = b.absolute_files(&inbox);
            b.keep();
            files
        });
        let todos = if req.spec {
            let mut markdown = String::new();
            files
                .first()
                .and_then(|file| fs::File::open(&**file).ok())
                .filter(|file| file.take(1024 * 1024).read_to_string(&mut markdown).is_ok())
                .map_or_else(Vec::new, |_| Todo::checklist(&markdown, true))
        } else {
            Vec::new()
        };
        let event = Event::MissionCreated {
            id,
            title: req.title,
            cwd,
            workspace,
            kind: MissionKind::Solo,
            solo: Some(Box::new(Solo {
                agent: agent.into(),
                model: model.into(),
                worker: req.worker,
                after: req.after,
                qa: req.qa,
                files,
                mcp,
                skills,
            })),
            origin: req.origin.filter(|o| crate::sessions::valid_id(o)),
            mcp: Vec::new(),
            skills: Vec::new(),
            review_agent: None,
            review_model: None,
        };
        self.claim_id(id);
        self.missions.push(Mission::new(id, self.policy));
        self.emit(id, event);
        if !todos.is_empty() {
            self.emit(id, Event::TodosChanged { mission: id, todos });
        }
        self.inputs.push_back((id, Input::Start));
        self.pump().await;
        Ok(json!({"ok": true, "mission": id}).to_string())
    }

    pub(super) fn workers(&self) -> Result<String, String> {
        let root = self.paths.state.join("workers");
        let mut rows = BTreeMap::new();
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(json!({"ok": true, "workers": []}).to_string());
            }
            Err(e) => return Err(e.to_string()),
        };
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|n| solo::valid_name(n)) else {
                continue;
            };
            let Some(w) = Worker::read(&entry.path()).map_err(|e| e.to_string())? else {
                continue;
            };
            let mut runs = self
                .missions
                .iter()
                .rev()
                .filter(|m| worker_name(m) == Some(name));
            let latest = runs.next();
            let busy = latest
                .into_iter()
                .chain(runs)
                .any(|m| !m.phase.is_terminal());
            rows.insert(name.to_owned(), json!({"name": name, "agent": w.agent, "model": w.model,
                "busy": busy, "last_run": latest.map(|m| m.id), "cwd": w.cwd, "session": w.session}));
        }
        Ok(json!({"ok": true, "workers": rows.into_values().collect::<Vec<_>>()}).to_string())
    }

    pub(super) async fn start_next_solo(&mut self) -> bool {
        let active = |m: &Mission| {
            !m.phase.is_terminal()
                && m.tasks
                    .last()
                    .is_some_and(|t| matches!(t.status, TaskStatus::Running | TaskStatus::Stalled))
        };
        let has_slot = self
            .missions
            .iter()
            .filter(|m| m.kind == MissionKind::Solo && active(m))
            .count()
            < usize::from(self.policy.max_workers);
        for (i, m) in self
            .missions
            .iter()
            .enumerate()
            .filter(|(_, m)| !m.phase.is_terminal())
        {
            let Some(run) = &m.solo else { continue };
            let Some(t) = m.tasks.last().filter(|t| t.status == TaskStatus::Queued) else {
                continue;
            };
            let mut pending = false;
            let mut failure = None;
            for &id in &run.after {
                match self.mission(id) {
                    Ok(d) if d.phase == Phase::Done => {}
                    Ok(d) if !d.phase.is_terminal() => pending = true,
                    _ => {
                        failure = Some(id);
                        break;
                    }
                }
            }
            if let Some(id) = failure {
                let result = solo::blocked(format!("prerequisite run {id} did not succeed"));
                self.inputs
                    .push_back((m.id, Input::TaskFinished(t.id, result)));
                return true;
            }
            if pending || !has_slot {
                continue;
            }
            if let Some(name) = run.worker.as_deref()
                && self.missions.iter().enumerate().any(|(j, x)| {
                    j != i
                        && !x.phase.is_terminal()
                        && worker_name(x) == Some(name)
                        && (j < i || active(x))
                })
            {
                continue;
            }
            self.spawn_task(t.id, t.role, None, None).await;
            return true;
        }
        false
    }

    pub(super) fn worker_turn_result(&self, task: TaskId) -> WorkerResult {
        let dir = self.paths.task_dir(task.mission(), task);
        let mut result = solo::read_result(&dir);
        if let Ok(m) = self.mission(task.mission())
            && let Some(name) = worker_name(m)
            && m.task(task).is_some_and(|t| t.role == Role::Impl)
            && let Err(e) = fs::read_to_string(dir.join("turn.done"))
                .map_err(|e| format!("reading worker exit status: {e}"))
                .and_then(|code| {
                    if code.trim() == "0" {
                        solo::save_session(&worker_dir(&self.paths.state, name), &dir)
                    } else {
                        Err(format!(
                            "worker did not close its session successfully (exit {})",
                            code.trim()
                        ))
                    }
                })
        {
            if result.status == ResultStatus::Done {
                result.status = ResultStatus::Blocked;
                result.blockers.push(e.into());
                return result;
            }
            eprintln!("dbotd: task {task}: {e}");
        }
        result
    }

    pub(super) fn wait_runs(&mut self, mut ids: Vec<MissionId>, reply: oneshot::Sender<Reply>) {
        if ids.is_empty() {
            ids.extend(
                self.missions
                    .iter()
                    .filter(|m| m.kind == MissionKind::Solo && !m.phase.is_terminal())
                    .map(|m| m.id),
            );
        }
        let mut runs = Vec::with_capacity(ids.len());
        for id in ids {
            let m = match self.mission(id) {
                Ok(m) if m.kind == MissionKind::Solo => m,
                _ => {
                    let _ = reply.send(Reply::Line(ipc::error_line(format!("no solo run {id}"))));
                    return;
                }
            };
            runs.push((id, m.phase.is_terminal().then(|| Settled::from_mission(m))));
        }
        let waiter = Waiter { runs, reply };
        if waiter.ready() {
            waiter.send();
        } else {
            self.run_waiters.push(waiter);
        }
    }

    pub(super) fn settle_run_waiters(&mut self, id: MissionId) {
        let Some(i) = self.idx(id) else { return };
        let m = &self.missions[i];
        let mut j = 0;
        while j < self.run_waiters.len() {
            let w = &mut self.run_waiters[j];
            if w.is_closed() {
                self.run_waiters.swap_remove(j);
                continue;
            }
            for (run, result) in &mut w.runs {
                if *run == id && result.is_none() {
                    *result = Some(Settled::from_mission(m));
                }
            }
            if w.ready() {
                self.run_waiters.swap_remove(j).send();
            } else {
                j += 1;
            }
        }
    }
}

pub(super) fn worker_name(m: &Mission) -> Option<&str> {
    m.solo.as_ref()?.worker.as_deref()
}
