//! Solo worker session files and CLI launch contracts.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use dbot_core::{Role, Solo, WorkerResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::Config;
use crate::lead::{self, model_args};
use crate::optin;
use crate::workspace::Effort;

#[derive(Serialize, Deserialize)]
pub(crate) struct Worker {
    pub agent: Box<str>,
    pub model: Box<str>,
    pub origin: Box<str>,
    pub cwd: Box<str>,
    pub session: Option<Box<str>>,
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

impl Worker {
    pub fn read(dir: &Path) -> io::Result<Option<Self>> {
        match fs::read(dir.join("worker.json")) {
            Ok(data) => Ok(Some(serde_json::from_slice(&data)?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        write_json(&dir.join("worker.json"), self)
    }
}

pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec(value)?)?;
    fs::rename(tmp, path)
}

// The last positional argument is appended by the backend. Record exit after the
// CLI closes the turn so a queued worker never resumes a half-written transcript.
const TURN: &str = r#"
mode=$1; shift
if [ "$mode" = capture ]; then
    ( "$@"; printf '%s\n' "$?" > "$DBOT_TASK_DIR/exit.status" ) |
        awk '{ print; fflush(); if (!seen && /"type"[[:space:]]*:[[:space:]]*"thread[.]started"/) {
            file = ENVIRON["DBOT_TASK_DIR"] "/thread.json"
            print > file; close(file); seen = 1
        } }'
    status=$(cat "$DBOT_TASK_DIR/exit.status")
else
    "$@"; status=$?
fi
printf '%s\n' "$status" > "$DBOT_TASK_DIR/turn.tmp" &&
mv "$DBOT_TASK_DIR/turn.tmp" "$DBOT_TASK_DIR/turn.done"
"#;

type Launch = (Vec<Box<str>>, Vec<(&'static str, String)>);

pub(crate) fn command(
    cfg: &Config,
    run: &Solo,
    task_dir: &Path,
    worker_dir: Option<&Path>,
    home: &Path,
) -> Result<Launch, String> {
    let agent = &*run.agent;
    let worker = worker_dir
        .map(Worker::read)
        .transpose()
        .map_err(|e| e.to_string())?
        .flatten();
    let session = worker.as_ref().and_then(|w| w.session.as_deref());
    let role_for_cmd = if agent == "codex" {
        Role::QaVerify
    } else {
        Role::Impl
    };
    let mut cmd = cfg
        .agent_cmd(agent, role_for_cmd)
        .ok_or_else(|| format!("unknown or empty agent command {agent:?}"))?
        .to_vec();
    let mut env = vec![
        ("DBOT_SOLO", "1".into()),
        ("DBOT_MODEL", run.model.to_string()),
    ];
    env.extend(optin::apply(
        home,
        agent,
        &mut cmd,
        task_dir,
        &run.mcp,
        &run.skills,
    )?);
    let mut capture = false;
    match agent {
        "omp" => {
            cmd.push("--print".into());
            if let Some(dir) = worker_dir {
                let dir = dir.join("session");
                fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                cmd.extend([
                    "--session-dir".into(),
                    dir.to_string_lossy().into_owned().into(),
                ]);
                if lead::has_omp_session(&dir) {
                    cmd.push("--continue".into());
                }
            } else {
                cmd.push("--no-session".into());
            }
        }
        "claude" => {
            cmd.push("--print".into());
            match (session, worker_dir) {
                (Some(id), _) => cmd.extend(["--resume".into(), id.into()]),
                (None, Some(_)) => {
                    let id = lead::new_uuid().map_err(|e| e.to_string())?;
                    fs::write(task_dir.join("claude.id"), &id).map_err(|e| e.to_string())?;
                    cmd.extend(["--session-id".into(), id.into()]);
                }
                (None, None) => cmd.push("--no-session-persistence".into()),
            }
        }
        "codex" => {
            if cmd.get(1).is_none_or(|s| &**s != "exec") {
                return Err("the codex oneshot_cmd must start with `codex exec`".into());
            }
            if session.is_some() {
                cmd.insert(2, "resume".into());
            } else if worker_dir.is_some() {
                cmd.push("--json".into());
                capture = true;
            } else {
                cmd.push("--ephemeral".into());
            }
        }
        "fake" => {
            if let Some(dir) = worker_dir {
                env.push(("DBOT_FAKE_SESSION_DIR", dir.display().to_string()));
            }
        }
        _ => {}
    }
    cmd.extend(
        model_args(agent, &run.model, Effort::Auto)
            .into_iter()
            .map(Into::into),
    );
    if matches!(agent, "omp" | "claude" | "codex") {
        cmd.push("--".into());
    }
    if agent == "codex"
        && let Some(id) = session
    {
        cmd.push(id.into());
    }
    let mode = if capture { "capture" } else { "normal" };
    let wrapper = ["sh", "-c", TURN, "dbot-turn", mode];
    Ok((
        wrapper.into_iter().map(Into::into).chain(cmd).collect(),
        env,
    ))
}

pub(crate) fn save_session(dir: &Path, task: &Path) -> Result<(), String> {
    let mut worker = Worker::read(dir)
        .map_err(|e| e.to_string())?
        .ok_or("named worker state is missing")?;
    if worker.session.is_some() {
        return Ok(());
    }
    let id = match &*worker.agent {
        "omp" if lead::has_omp_session(&dir.join("session")) => {
            Some(dir.join("session").display().to_string())
        }
        "claude" if task.join("claude.id").is_file() => {
            Some(fs::read_to_string(task.join("claude.id")).map_err(|e| e.to_string())?)
        }
        "codex" => {
            let bytes = fs::read(task.join("thread.json"))
                .map_err(|e| format!("reading Codex thread id: {e}"))?;
            let v: Value = serde_json::from_slice(&bytes)
                .map_err(|e| format!("invalid Codex thread event: {e}"))?;
            v["thread_id"]
                .as_str()
                .filter(|s| {
                    v["type"] == "thread.started"
                        && s.len() == 36
                        && s.bytes().enumerate().all(|(i, b)| {
                            if matches!(i, 8 | 13 | 18 | 23) {
                                b == b'-'
                            } else {
                                b.is_ascii_hexdigit()
                            }
                        })
                })
                .map(str::to_owned)
        }
        "fake" if dir.join("memory").is_file() => Some(dir.display().to_string()),
        _ => None,
    };
    worker.session = Some(
        id.ok_or("the agent did not save a resumable session")?
            .into(),
    );
    worker.save(dir).map_err(|e| format!("saving session: {e}"))
}

pub(crate) fn read_result(dir: &Path) -> WorkerResult {
    match fs::read(dir.join("result.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .unwrap_or_else(|e| WorkerResult::failed(format!("bad result.json: {e}"))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let code = fs::read_to_string(dir.join("turn.done")).unwrap_or_default();
            blocked(format!(
                "worker exited without writing result.json (exit {})",
                code.trim()
            ))
        }
        Err(e) => blocked(format!("reading result.json: {e}")),
    }
}

pub(crate) fn blocked(summary: impl Into<Box<str>>) -> WorkerResult {
    WorkerResult {
        status: dbot_core::ResultStatus::Blocked,
        ..WorkerResult::failed(summary)
    }
}

pub(crate) fn worker_dir(state: &Path, name: &str) -> PathBuf {
    state.join("workers").join(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn codex_wrapper_captures_a_thread_and_resumes_that_exact_thread() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let script = dir.join("codex");
        fs::write(
            &script,
            r#"#!/bin/sh
case "$*" in
  'exec --json -m routed -- instruction')
     printf '%s\n' '{"type": "thread.started", "thread_id": "12345678-0000-0000-0000-123456789abc"}'
     printf '%s\n' '{"status":"done","summary":"new turn"}' > "$DBOT_TASK_DIR/result.json"
     ;;
  'exec resume -m routed -- 12345678-0000-0000-0000-123456789abc instruction')
     printf '%s\n' '{"status":"done","summary":"same thread"}' > "$DBOT_TASK_DIR/result.json"
     ;;
  *) exit 17 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let mut cfg = Config::default();
        cfg.agents
            .iter_mut()
            .find(|a| &*a.name == "codex")
            .unwrap()
            .oneshot_cmd = Some(vec![
            script.to_string_lossy().into_owned().into(),
            "exec".into(),
        ]);
        let worker = dir.join("worker");
        let run = Solo {
            agent: "codex".into(),
            model: "routed".into(),
            worker: Some("dev".into()),
            after: Vec::new(),
            qa: false,
            files: Vec::new(),
            mcp: Vec::new(),
            skills: Vec::new(),
        };
        Worker {
            agent: run.agent.clone(),
            model: run.model.clone(),
            origin: "/tmp".into(),
            cwd: "/tmp".into(),
            session: None,
        }
        .save(&worker)
        .unwrap();
        for (i, summary) in ["new turn", "same thread"].into_iter().enumerate() {
            let task = dir.join(i.to_string());
            fs::create_dir(&task).unwrap();
            let (argv, env) = command(&cfg, &run, &task, Some(&worker), dir).unwrap();
            let output = std::process::Command::new(&*argv[0])
                .args(argv[1..].iter().map(Box::as_ref))
                .arg("instruction")
                .env("DBOT_TASK_DIR", &task)
                .envs(env)
                .output()
                .unwrap();
            assert_eq!(read_result(&task).summary.as_ref(), summary, "{output:?}");
            assert_eq!(fs::read_to_string(task.join("turn.done")).unwrap(), "0\n");
            save_session(&worker, &task).unwrap();
        }
    }
}
