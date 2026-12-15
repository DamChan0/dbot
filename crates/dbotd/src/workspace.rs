//! Workspaces: persisted config, chat log, git worktree creation.
//!
//! `$XDG_STATE_HOME/dbot/workspaces/<id>/` holds `workspace.json`, the append-only
//! `chat.jsonl` and the lead's session dir `lead/`. Nothing here is kept in memory beyond
//! the small config struct.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use dbot_core::{MissionId, WsId};
use serde::{Deserialize, Serialize};

use crate::paths::Paths;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LeadAgent {
    #[default]
    Omp,
    Claude,
    Codex,
}

impl LeadAgent {
    /// The program name, as in the first word of an agent command.
    pub fn cli(self) -> &'static str {
        match self {
            Self::Omp => "omp",
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }
}

/// Reasoning effort of the lead and the workers; `auto` leaves it to the CLI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    #[default]
    Auto,
    Low,
    Medium,
    High,
}

impl Effort {
    /// The value the CLIs take; `None` for `auto` (no flag).
    pub fn level(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Low => Some("low"),
            Self::Medium => Some("medium"),
            Self::High => Some("high"),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workspace {
    pub id: WsId,
    pub name: Box<str>,
    /// Where the lead and the missions' workers run (the worktree, when one was made).
    pub cwd: Box<str>,
    /// The repository the worktree was cut from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<Box<str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<Box<str>>,
    #[serde(default)]
    pub notes: Box<str>,
    #[serde(default)]
    pub context_files: Vec<Box<str>>,
    #[serde(default)]
    pub lead_agent: LeadAgent,
    /// Model of the lead and of the workers that run the same CLI; empty = the CLI's default.
    #[serde(default)]
    pub model: Box<str>,
    #[serde(default)]
    pub effort: Effort,
}

/// Atomic: a crash leaves the old file or the new one, never half of one.
pub fn save(paths: &Paths, w: &Workspace) -> io::Result<()> {
    let dir = paths.ws_dir(w.id);
    fs::create_dir_all(dir.join("lead"))?;
    let tmp = dir.join("workspace.json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(w)?)?;
    fs::rename(tmp, dir.join("workspace.json"))
}

/// All saved workspaces sorted by id. Unreadable ones are reported and skipped.
pub fn load_all(paths: &Paths) -> io::Result<Vec<Workspace>> {
    let dir = match fs::read_dir(paths.workspaces()) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for entry in dir {
        let path = entry?.path().join("workspace.json");
        if !path.exists() {
            continue;
        }
        match fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|b| serde_json::from_slice::<Workspace>(&b).map_err(|e| e.to_string()))
        {
            Ok(w) => out.push(w),
            Err(e) => eprintln!("dbotd: skipping {}: {e}", path.display()),
        }
    }
    out.sort_by_key(|w| w.id);
    Ok(out)
}

#[derive(Serialize)]
pub struct ChatMsg<'a> {
    pub ts: u64,
    /// `user`, `lead` or `system`.
    pub role: &'a str,
    pub text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mission: Option<MissionId>,
    #[serde(skip_serializing_if = "<[Box<str>]>::is_empty")]
    pub files: &'a [Box<str>],
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Appends one line; the file is opened per message so no fd is held while idle.
pub fn append_chat(paths: &Paths, ws: WsId, msg: &ChatMsg<'_>) -> io::Result<()> {
    let mut line = serde_json::to_vec(msg)?;
    line.push(b'\n');
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.ws_dir(ws).join("chat.jsonl"))?
        .write_all(&line)
}

/// Longest tail of chat.jsonl read for one history request.
const HISTORY_WINDOW: u64 = 2 << 20;

/// The last `limit` chat lines (raw JSON, oldest first), read from the end of the file.
pub fn history(paths: &Paths, ws: WsId, limit: usize) -> io::Result<Vec<String>> {
    let mut f = match File::open(paths.ws_dir(ws).join("chat.jsonl")) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let len = f.metadata()?.len();
    let start = len.saturating_sub(HISTORY_WINDOW);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    f.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    let mut lines = text.lines();
    // Starting mid-file, the first line is a fragment.
    if start > 0 {
        lines.next();
    }
    // A line that is not JSON (torn write) would break the whole reply.
    let all: Vec<&str> = lines
        .filter(|l| serde_json::from_str::<serde::de::IgnoredAny>(l).is_ok())
        .collect();
    let from = all.len().saturating_sub(limit);
    Ok(all[from..].iter().map(|l| (*l).to_owned()).collect())
}

fn slug(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect()
}

async fn git(args: &[&str]) -> Result<std::process::Output, String> {
    tokio::process::Command::new("git")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| format!("git: {e}"))
}

/// `git worktree add <data>/worktrees/<ws>-<branch>` on `branch` (created when it does
/// not exist yet). Returns the worktree path; git's own message on failure.
pub async fn make_worktree(
    paths: &Paths,
    ws: WsId,
    repo: &str,
    branch: &str,
) -> Result<PathBuf, String> {
    if branch.starts_with('-') {
        return Err(format!("bad branch name {branch:?}"));
    }
    if !git(&["-C", repo, "rev-parse", "--git-dir"])
        .await?
        .status
        .success()
    {
        return Err(format!(
            "{repo} is not a git repository; leave the branch empty to use the folder as is"
        ));
    }
    let path = paths.worktrees().join(format!("{ws}-{}", slug(branch)));
    fs::create_dir_all(paths.worktrees()).map_err(|e| e.to_string())?;
    let target = path.to_string_lossy();
    let exists = git(&[
        "-C",
        repo,
        "show-ref",
        "--verify",
        "--quiet",
        &format!("refs/heads/{branch}"),
    ])
    .await?
    .status
    .success();
    let out = if exists {
        git(&["-C", repo, "worktree", "add", &target, branch]).await?
    } else {
        git(&["-C", repo, "worktree", "add", &target, "-b", branch]).await?
    };
    if out.status.success() {
        Ok(path)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

pub(crate) async fn make_run_worktree(
    paths: &Paths,
    id: MissionId,
    repo: &str,
    branch: &str,
) -> Result<PathBuf, String> {
    if branch.is_empty() || branch.starts_with('-') {
        return Err(format!("bad branch name {branch:?}"));
    }
    let root = paths.worktrees();
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let path = root.join(format!("run-{id}-{}", slug(branch)));
    let out = git(&[
        "-C",
        repo,
        "worktree",
        "add",
        "-b",
        branch,
        "--",
        &path.to_string_lossy(),
    ])
    .await?;
    if out.status.success() {
        Ok(path)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(id: u32) -> Workspace {
        Workspace {
            id: WsId(id),
            name: "demo".into(),
            cwd: "/tmp".into(),
            repo: None,
            branch: None,
            notes: "n".into(),
            context_files: vec!["/tmp/a.md".into()],
            lead_agent: LeadAgent::Claude,
            model: "opus".into(),
            effort: Effort::High,
        }
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        save(&paths, &ws(10)).unwrap();
        save(&paths, &ws(2)).unwrap();
        let all = load_all(&paths).unwrap();
        assert_eq!(all.iter().map(|w| w.id.0).collect::<Vec<_>>(), [2, 10]);
        assert_eq!(all[0].lead_agent, LeadAgent::Claude);
        assert_eq!(&*all[0].context_files[0], "/tmp/a.md");
        assert_eq!((&*all[0].model, all[0].effort), ("opus", Effort::High));
        // A workspace.json without the later fields still loads.
        fs::create_dir_all(paths.ws_dir(WsId(3))).unwrap();
        fs::write(
            paths.ws_dir(WsId(3)).join("workspace.json"),
            r#"{"id":"w3","name":"x","cwd":"/tmp"}"#,
        )
        .unwrap();
        let all = load_all(&paths).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!((&*all[1].model, all[1].effort), ("", Effort::Auto));
    }

    #[test]
    fn history_returns_the_last_lines() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        save(&paths, &ws(0)).unwrap();
        assert!(history(&paths, WsId(0), 5).unwrap().is_empty());
        for i in 0..7 {
            let text = format!("m{i}");
            let m = ChatMsg {
                ts: i,
                role: "user",
                text: &text,
                mission: None,
                files: &[],
            };
            append_chat(&paths, WsId(0), &m).unwrap();
        }
        let h = history(&paths, WsId(0), 3).unwrap();
        assert_eq!(h.len(), 3);
        assert!(h[0].contains("\"m4\"") && h[2].contains("\"m6\""), "{h:?}");
    }
}
