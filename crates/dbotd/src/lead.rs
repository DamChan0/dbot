//! The lead (팀장): one agent conversation per workspace. Each chat message is one
//! non-interactive turn of that agent that continues the same conversation; the lead acts
//! on missions only through the `dbot` CLI.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use dbot_core::WsId;
use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

use crate::backend::pty::kill_group;
use crate::config::Config;
use crate::workspace::{LeadAgent, Workspace};

/// Captured stdout per turn; the rest is drained and dropped.
pub const MAX_OUT: u64 = 256 * 1024;
/// Messages waiting behind the running turn.
pub const MAX_QUEUE: usize = 8;
/// Chat lines given to an agent that cannot continue a session (codex).
const HISTORY_LINES: usize = 20;

pub enum Outcome {
    Reply(String),
    Failed(String),
    Timeout,
}

pub struct Done {
    pub ws: WsId,
    pub pid: u32,
    pub outcome: Outcome,
}

pub struct Cmd {
    pub argv: Vec<String>,
    /// Claude session id to store once the first turn succeeded.
    pub new_claude_id: Option<String>,
}

pub fn brief(ws: &Workspace, missions: &str) -> String {
    let mut s = String::with_capacity(2048);
    let _ = write!(
        s,
        "You are the lead (팀장) of the Dbot workspace \"{name}\" ({id}). Reply to the user in Korean, tersely.\n\
For each message you decide: answer directly, ask back when the order is ambiguous, or turn it\n\
into a mission. Create a mission only for real work. Never do the workers' job (editing code,\n\
running builds) yourself, and never run `git push` or any deploy.\n\n\
## Workspace\nFolder: {cwd}\n",
        name = ws.name,
        id = ws.id,
        cwd = ws.cwd,
    );
    if let Some(b) = &ws.branch {
        let _ = writeln!(s, "Branch: {b}");
    }
    if !ws.notes.trim().is_empty() {
        let _ = write!(s, "\nNotes from the user:\n{}\n", ws.notes);
    }
    if !ws.context_files.is_empty() {
        s.push_str("\nRead these files first:\n");
        for f in &ws.context_files {
            let _ = writeln!(s, "- {f}");
        }
    }
    let _ = write!(
        s,
        "\n## Missions of this workspace\n{}\n\
## Dbot CLI (your only way to act on missions)\n\
dbot mission create \"<title>\" --cwd {cwd} --workspace {id}   start a mission\n\
dbot status --json                                              missions, tasks, asks\n\
dbot approve <mission>                                          approve a plan\n\
dbot reject <mission> \"<reason>\"                                send a plan back\n\
dbot retry <task>  |  dbot cancel <mission>  |  dbot answer <task> \"<text>\"\n\
After creating a mission tell the user its id; it waits for plan approval unless approved.\n",
        if missions.is_empty() {
            "(none yet)\n"
        } else {
            missions
        },
        cwd = ws.cwd,
        id = ws.id,
    );
    s
}

/// omp keeps its conversation as `*.jsonl` files in `--session-dir`.
fn has_omp_session(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|d| {
        d.flatten()
            .any(|e| e.file_name().to_string_lossy().ends_with(".jsonl"))
    })
}

fn new_uuid() -> io::Result<String> {
    Ok(fs::read_to_string("/proc/sys/kernel/random/uuid")?
        .trim()
        .to_owned())
}

/// Brief + recent chat + the new message, for agents that take no separate system prompt.
fn full_prompt(brief: &str, history: &[String], msg: &str) -> String {
    let mut p = String::with_capacity(brief.len() + msg.len() + 1024);
    p.push_str(brief);
    if !history.is_empty() {
        p.push_str("\n## Conversation so far\n");
        let skip = history.len().saturating_sub(HISTORY_LINES);
        for l in &history[skip..] {
            if let Ok(v) = serde_json::from_str::<Value>(l) {
                let _ = writeln!(
                    p,
                    "{}: {}",
                    v["role"].as_str().unwrap_or("?"),
                    v["text"].as_str().unwrap_or("")
                );
            }
        }
    }
    let _ = write!(p, "\n## New message from the user (answer this)\n{msg}\n");
    p
}

/// The command for one turn. `history` is only used by codex. A configured `lead_cmd`
/// (tests, the fake lead) replaces the real agents; the message is its last argument.
pub fn command(
    cfg: &Config,
    ws: &Workspace,
    lead_dir: &Path,
    brief_text: &str,
    history: &[String],
    msg: &str,
) -> io::Result<Cmd> {
    let s = |x: &str| x.to_owned();
    if let Some(c) = &cfg.lead_cmd {
        let mut argv: Vec<String> = c.iter().map(|a| a.to_string()).collect();
        argv.push(s(msg));
        return Ok(Cmd {
            argv,
            new_claude_id: None,
        });
    }
    let mut new_claude_id = None;
    let argv = match ws.lead_agent {
        LeadAgent::Omp => {
            let mut a = vec![s("omp"), s("-p"), s("--auto-approve")];
            a.extend([s("--session-dir"), lead_dir.display().to_string()]);
            if has_omp_session(lead_dir) {
                a.push(s("-c"));
            }
            a.extend([
                s("--append-system-prompt"),
                lead_dir.join("brief.md").display().to_string(),
                s("--"),
                s(msg),
            ]);
            a
        }
        LeadAgent::Claude => {
            // Claude freezes the system prompt at the first request, so the brief (which
            // changes every turn) travels in the message instead.
            let saved = fs::read_to_string(lead_dir.join("claude.id"))
                .map(|x| x.trim().to_owned())
                .ok()
                .filter(|x| !x.is_empty());
            let mut a = vec![s("claude"), s("-p"), s("--dangerously-skip-permissions")];
            match saved {
                Some(id) => a.extend([s("--resume"), id]),
                None => {
                    let id = new_uuid()?;
                    a.extend([s("--session-id"), id.clone()]);
                    new_claude_id = Some(id);
                }
            }
            a.extend([s("--"), full_prompt(brief_text, &[], msg)]);
            a
        }
        // `codex exec resume --last` picks the newest session of the folder, which the
        // workers' own codex runs also write: unreliable, so every turn starts fresh and
        // gets the recent chat instead.
        LeadAgent::Codex => vec![
            s("codex"),
            s("exec"),
            s("--dangerously-bypass-approvals-and-sandbox"),
            s("--skip-git-repo-check"),
            s("--"),
            full_prompt(brief_text, history, msg),
        ],
    };
    Ok(Cmd {
        argv,
        new_claude_id,
    })
}

/// Starts the turn in its own process group (so a timeout or stop reaches its children).
/// stderr goes to a file: it is only read when the turn fails.
pub fn spawn(
    argv: &[String],
    cwd: &Path,
    env: &[(&str, OsString)],
    stderr: &Path,
) -> io::Result<Child> {
    let (prog, args) = argv
        .split_first()
        .ok_or_else(|| io::Error::other("empty lead command"))?;
    Command::new(prog)
        .args(args)
        .current_dir(cwd)
        .envs(env.iter().map(|(k, v)| (*k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(File::create(stderr)?)
        .process_group(0)
        .spawn()
}

fn stderr_tail(path: &Path) -> String {
    let Ok(mut f) = File::open(path) else {
        return String::new();
    };
    let len = f.metadata().map_or(0, |m| m.len());
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(600)));
    let mut b = Vec::new();
    let _ = f.read_to_end(&mut b);
    String::from_utf8_lossy(&b).trim().to_owned()
}

/// Waits for the turn, keeping at most `MAX_OUT` of stdout; kills the process group after
/// `limit`. Reports through `done`.
pub async fn collect(
    mut child: Child,
    ws: WsId,
    limit: Duration,
    stderr: std::path::PathBuf,
    done: mpsc::Sender<Done>,
) {
    let pid = child.id().unwrap_or(0);
    let mut out = Vec::new();
    let mut stdout = child.stdout.take();
    let run = async {
        if let Some(so) = stdout.as_mut() {
            (&mut *so).take(MAX_OUT).read_to_end(&mut out).await?;
            tokio::io::copy(so, &mut tokio::io::sink()).await?;
        }
        child.wait().await
    };
    let outcome = match tokio::time::timeout(limit, run).await {
        Err(_) => {
            if pid > 0 {
                let _ = kill_group(pid as i32, libc::SIGKILL);
            }
            let _ = child.wait().await;
            Outcome::Timeout
        }
        Ok(Err(e)) => Outcome::Failed(e.to_string()),
        Ok(Ok(st)) if st.success() => {
            let mut text = String::from_utf8_lossy(&out).trim().to_owned();
            if out.len() as u64 >= MAX_OUT {
                text.push_str("\n…(256 KiB에서 잘림)");
            }
            Outcome::Reply(text)
        }
        Ok(Ok(st)) => {
            let tail = stderr_tail(&stderr);
            Outcome::Failed(if tail.is_empty() {
                format!("lead {st}")
            } else {
                format!("lead {st}: {tail}")
            })
        }
    };
    let _ = done.send(Done { ws, pid, outcome }).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(agent: LeadAgent) -> Workspace {
        Workspace {
            id: WsId(1),
            name: "demo".into(),
            cwd: "/tmp/x".into(),
            repo: None,
            branch: Some("feat".into()),
            notes: "use tabs".into(),
            context_files: vec!["/tmp/x/NOTES.md".into()],
            lead_agent: agent,
        }
    }

    #[test]
    fn brief_names_workspace_notes_files_and_cli() {
        let b = brief(&ws(LeadAgent::Omp), "m3 \"fix\" plan_review\n");
        for needle in [
            "demo",
            "w1",
            "/tmp/x",
            "feat",
            "use tabs",
            "/tmp/x/NOTES.md",
            "m3 \"fix\"",
            "--workspace w1",
            "dbot approve",
        ] {
            assert!(b.contains(needle), "{needle}\n{b}");
        }
    }

    #[test]
    fn omp_continues_only_after_a_session_exists() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::default();
        let w = ws(LeadAgent::Omp);
        let first = command(&cfg, &w, dir.path(), "b", &[], "hi").unwrap().argv;
        assert!(!first.contains(&"-c".to_owned()), "{first:?}");
        assert_eq!(first.last().unwrap(), "hi");
        fs::write(dir.path().join("2026_abc.jsonl"), "").unwrap();
        let next = command(&cfg, &w, dir.path(), "b", &[], "hi").unwrap().argv;
        assert!(next.contains(&"-c".to_owned()), "{next:?}");
    }

    #[test]
    fn claude_resumes_the_stored_id_and_codex_gets_history() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::default();
        let c = command(&cfg, &ws(LeadAgent::Claude), dir.path(), "b", &[], "hi").unwrap();
        let id = c.new_claude_id.clone().unwrap();
        assert!(c.argv.windows(2).any(|w| w == ["--session-id", &id]));
        fs::write(dir.path().join("claude.id"), format!("{id}\n")).unwrap();
        let c = command(&cfg, &ws(LeadAgent::Claude), dir.path(), "b", &[], "hi").unwrap();
        assert!(c.new_claude_id.is_none());
        assert!(c.argv.windows(2).any(|w| w == ["--resume", &id]));

        let hist = vec![r#"{"role":"user","text":"earlier question"}"#.to_owned()];
        let c = command(&cfg, &ws(LeadAgent::Codex), dir.path(), "b", &hist, "now").unwrap();
        let prompt = c.argv.last().unwrap();
        assert!(prompt.contains("user: earlier question") && prompt.ends_with("now\n"));
    }
}
