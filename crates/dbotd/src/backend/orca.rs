//! Workers in Orca terminal tabs via the `orca-ide` CLI, so the user watches them live.
//! Output stays in Orca; results still come back through `result.json`.

use std::io;
use std::path::Path;

use dbot_core::SessionId;
use serde_json::Value;
use tokio::process::Command;

use super::SpawnSpec;

const ORCA: &str = "orca-ide";

#[derive(Default)]
pub struct OrcaBackend {
    /// Orca terminal handle per `SessionId`.
    handles: Vec<Option<Box<str>>>,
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

/// `cd <cwd> && env K=V.. <cmd..> "$(cat <prompt_file>)"` for the tab's shell.
pub fn command_line(spec: &SpawnSpec<'_>) -> String {
    let mut s = String::from("cd ");
    quote(&spec.cwd.to_string_lossy(), &mut s);
    s.push_str("&& env ");
    for (k, v) in spec.env {
        quote(&format!("{k}={v}"), &mut s);
    }
    for a in spec.cmd {
        quote(a, &mut s);
    }
    s.push_str("\"$(cat ");
    quote(&spec.prompt_file.to_string_lossy(), &mut s);
    s.pop();
    s.push_str(")\"");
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
        return Err(io::Error::other(format!(
            "{ORCA} {}: {}{}",
            args.first().copied().unwrap_or(""),
            String::from_utf8_lossy(&out.stderr).trim(),
            String::from_utf8_lossy(&out.stdout).trim()
        )));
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
    fn handle(&self, s: SessionId) -> io::Result<&str> {
        self.handles
            .get(s.0 as usize)
            .and_then(|h| h.as_deref())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "no orca terminal"))
    }

    pub async fn spawn(&mut self, s: SessionId, spec: &SpawnSpec<'_>) -> io::Result<()> {
        let worktree = format!("path:{}", spec.cwd.display());
        let line = command_line(spec);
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
        let i = s.0 as usize;
        if self.handles.len() <= i {
            self.handles.resize_with(i + 1, || None);
        }
        self.handles[i] = Some(h.into());
        Ok(())
    }

    pub async fn send(&mut self, s: SessionId, text: &str) -> io::Result<()> {
        let h = self.handle(s)?;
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
        let Ok(h) = self.handle(s) else { return Ok(()) };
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
            prompt: "",
            prompt_file: Path::new("/t/prompt.md"),
            title: "t",
            env: &env,
        };
        assert_eq!(
            command_line(&spec),
            r#"cd '/a b' && env 'DBOT_ROLE=impl' 'omp' '--x=it'\''s' "$(cat '/t/prompt.md')""#
        );
    }

    #[test]
    fn handle_found_anywhere() {
        let v: Value =
            serde_json::from_str(r#"{"ok":true,"result":{"terminal":{"handle":"term_1"}}}"#)
                .unwrap();
        assert_eq!(find_handle(&v), Some("term_1"));
    }
}
