//! Workers in Orca terminal tabs via the `orca-ide` CLI, so the user watches them live.
//! Output stays in Orca; results still come back through `result.json`.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use dbot_core::SessionId;
use serde_json::Value;
use tokio::process::Command;

use super::{Probe, SpawnSpec};

const ORCA: &str = "orca-ide";

pub struct OrcaBackend {
    /// Orca terminal handle per `SessionId`.
    handles: Vec<Option<Box<str>>>,
    /// `<s>.exit` here = the tab's worker has exited (its shell is all that is left).
    exit_dir: PathBuf,
}

/// True when the Orca runtime answers (`orca-ide status` exits 0 even when it is down).
pub fn running() -> bool {
    std::process::Command::new(ORCA)
        .args(["status", "--json"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok())
        .and_then(|v| v.pointer("/result/runtime/reachable")?.as_bool())
        .unwrap_or(false)
}

fn quote(s: &str, out: &mut String) {
    out.push('\'');
    out.push_str(&s.replace('\'', r"'\''"));
    out.push('\'');
    out.push(' ');
}

/// `cd <cwd> && env K=V.. <cmd..> <prompt>; echo $? > <exit_file>` for the tab's shell.
pub fn command_line(spec: &SpawnSpec<'_>, exit_file: &Path) -> String {
    let mut s = String::from("cd ");
    quote(&spec.cwd.to_string_lossy(), &mut s);
    s.push_str("&& env ");
    for (k, v) in spec.env {
        quote(&format!("{k}={v}"), &mut s);
    }
    for a in spec.cmd {
        quote(a, &mut s);
    }
    quote(spec.prompt, &mut s);
    s.pop();
    s.push_str("; echo $? > ");
    quote(&exit_file.to_string_lossy(), &mut s);
    s.pop();
    s
}

async fn orca(args: &[&str], cwd: Option<&Path>) -> io::Result<Value> {
    let mut cmd = Command::new(ORCA);
    cmd.args(args).arg("--json");
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    let out = cmd.output().await?;
    if !out.status.success() {
        let v: Option<Value> = serde_json::from_slice(&out.stdout).ok();
        let msg = v
            .as_ref()
            .and_then(|v| v.pointer("/error/message")?.as_str())
            .map_or_else(
                || {
                    format!(
                        "{}{}",
                        String::from_utf8_lossy(&out.stderr).trim(),
                        String::from_utf8_lossy(&out.stdout).trim()
                    )
                },
                str::to_string,
            );
        let code = v.as_ref().and_then(|v| v.pointer("/error/code")?.as_str());
        let hint = match (code, cwd) {
            (Some("selector_not_found"), Some(d)) => format!(
                " ({} is not an Orca workspace: run `{ORCA} repo add --path {}`, or set backend = \"pty\")",
                d.display(),
                d.display()
            ),
            _ => String::new(),
        };
        let cmd = args.iter().take(2).copied().collect::<Vec<_>>().join(" ");
        return Err(io::Error::other(format!("{ORCA} {cmd}: {msg}{hint}")));
    }
    serde_json::from_slice(&out.stdout).map_err(io::Error::other)
}

fn find_handle(v: &Value) -> Option<&str> {
    match v {
        Value::Object(m) => m
            .get("handle")
            .and_then(Value::as_str)
            .or_else(|| m.values().find_map(find_handle)),
        Value::Array(a) => a.iter().find_map(find_handle),
        _ => None,
    }
}

impl OrcaBackend {
    pub fn new(exit_dir: PathBuf) -> Self {
        OrcaBackend {
            handles: Vec::new(),
            exit_dir,
        }
    }

    fn exit_file(&self, s: SessionId) -> PathBuf {
        self.exit_dir.join(format!("{}.exit", s.0))
    }

    pub fn handle(&self, s: SessionId) -> io::Result<&str> {
        self.handles
            .get(s.0 as usize)
            .and_then(|h| h.as_deref())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotConnected,
                    format!("no Orca terminal known for session {s}"),
                )
            })
    }

    /// Re-attaches a session to its terminal after an engine restart.
    pub fn restore(&mut self, s: SessionId, handle: &str) {
        let i = s.0 as usize;
        if self.handles.len() <= i {
            self.handles.resize_with(i + 1, || None);
        }
        self.handles[i] = Some(handle.into());
    }

    pub async fn spawn(&mut self, s: SessionId, spec: &SpawnSpec<'_>) -> io::Result<()> {
        std::fs::create_dir_all(&self.exit_dir)?;
        let exit_file = self.exit_file(s);
        let _ = std::fs::remove_file(&exit_file);
        let worktree = format!("path:{}", spec.cwd.display());
        let line = command_line(spec, &exit_file);
        let v = orca(
            &[
                "terminal",
                "create",
                "--worktree",
                &worktree,
                "--title",
                spec.title,
                "--command",
                &line,
            ],
            Some(spec.cwd),
        )
        .await?;
        let h = find_handle(&v)
            .ok_or_else(|| io::Error::other(format!("no terminal handle in {v}")))?;
        let h = h.to_string();
        self.restore(s, &h);
        Ok(())
    }

    /// Types into the tab only while the worker runs: once it exits, text would go to
    /// the bare shell and run as commands.
    pub async fn send(&mut self, s: SessionId, text: &str) -> io::Result<()> {
        let h = self.handle(s)?;
        if self.exit_file(s).exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "the worker in this Orca tab has exited",
            ));
        }
        orca(
            &[
                "terminal",
                "send",
                "--terminal",
                h,
                "--text",
                text,
                "--enter",
            ],
            None,
        )
        .await
        .map(drop)
    }

    pub async fn stop(&mut self, s: SessionId) -> io::Result<()> {
        let h = self.handle(s)?;
        orca(&["terminal", "close", "--terminal", h], None).await?;
        self.handles[s.0 as usize] = None;
        Ok(())
    }

    pub async fn open(&self, s: SessionId) -> io::Result<()> {
        let h = self.handle(s)?;
        orca(&["terminal", "switch", "--terminal", h], None)
            .await
            .map(drop)
    }

    /// One `terminal list` for all sessions. Gone: no handle, the worker's exit file, or a
    /// terminal missing from a complete list. A failed or truncated list proves nothing.
    pub async fn probe(&self, ss: &[SessionId]) -> Vec<Probe> {
        let list = orca(&["terminal", "list"], None).await.ok();
        let terms = list
            .as_ref()
            .filter(|v| v.pointer("/result/truncated") != Some(&Value::Bool(true)))
            .and_then(|v| v.pointer("/result/terminals")?.as_array())
            .map(Vec::as_slice);
        let now_ms = crate::workspace::now_ms();
        ss.iter()
            .map(|&s| match self.handle(s) {
                Ok(h) if !self.exit_file(s).exists() => judge(terms, h, now_ms),
                _ => Probe::DEAD,
            })
            .collect()
    }

    /// The last `lines` lines Orca kept for the terminal (escape sequences stripped).
    pub async fn recent(&self, s: SessionId, lines: usize, out: &mut Vec<u8>) -> io::Result<()> {
        let h = self.handle(s)?;
        let n = lines.to_string();
        let v = orca(&["terminal", "read", "--terminal", h, "--limit", &n], None).await?;
        let tail = v
            .pointer("/result/terminal/tail")
            .and_then(Value::as_array)
            .ok_or_else(|| io::Error::other(format!("no tail in {v}")))?;
        for l in tail.iter().filter_map(Value::as_str) {
            out.extend_from_slice(l.as_bytes());
            out.push(b'\n');
        }
        Ok(())
    }
}

/// A live terminal's entry in `terminal list`: alive, with its `lastOutputAt` (unix ms).
fn judge(terms: Option<&[Value]>, handle: &str, now_ms: u64) -> Probe {
    let Some(terms) = terms else {
        return Probe {
            alive: None,
            last_output: None,
        };
    };
    let Some(t) = terms.iter().find(|t| t["handle"] == handle) else {
        return Probe::DEAD;
    };
    let ago =
        |at: u64| Instant::now().checked_sub(Duration::from_millis(now_ms.saturating_sub(at)));
    Probe {
        alive: Some(true),
        last_output: t["lastOutputAt"].as_u64().and_then(ago),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_quotes_everything() {
        let cmd: Vec<Box<str>> = vec!["omp".into(), "--x=it's".into()];
        let env = [("DBOT_ROLE", "impl".to_string())];
        let spec = SpawnSpec {
            cmd: &cmd,
            cwd: Path::new("/a b"),
            prompt: "Read /t/prompt.md",
            title: "t",
            env: &env,
        };
        assert_eq!(
            command_line(&spec, Path::new("/s/3.exit")),
            r#"cd '/a b' && env 'DBOT_ROLE=impl' 'omp' '--x=it'\''s' 'Read /t/prompt.md'; echo $? > '/s/3.exit'"#
        );
    }

    #[test]
    fn handle_found_anywhere() {
        let v: Value =
            serde_json::from_str(r#"{"ok":true,"result":{"terminal":{"handle":"term_1"}}}"#)
                .unwrap();
        assert_eq!(find_handle(&v), Some("term_1"));
    }

    #[test]
    fn probe_reads_the_terminal_list() {
        let v: Value = serde_json::from_str(
            r#"[{"handle":"term_1","lastOutputAt":9000},{"handle":"term_2"}]"#,
        )
        .unwrap();
        let terms = v.as_array().map(Vec::as_slice);
        let p = judge(terms, "term_1", 10_000);
        assert_eq!(p.alive, Some(true));
        let ago = p.last_output.unwrap().elapsed();
        assert!(ago >= Duration::from_secs(1) && ago < Duration::from_secs(5));
        assert_eq!(judge(terms, "term_2", 0).last_output, None);
        assert_eq!(judge(terms, "term_3", 0), Probe::DEAD);
        assert_eq!(judge(None, "term_1", 0).alive, None);
    }
}
