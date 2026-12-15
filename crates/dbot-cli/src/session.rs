//! `dbot session`: agent sessions that are in dbot mode (see the `/dbot-mode` command).
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Subcommand;
use dbotd::paths::Paths;
use serde_json::{Value, json};

use super::{call, fail};

#[derive(Subcommand)]
pub(crate) enum Session {
    /// Register (or refresh) a session in dbot mode. Run by the dbot-mode extension each turn.
    Attach {
        /// Agent harness of the session (omp, pi, claude).
        #[arg(long)]
        harness: String,
        #[arg(long)]
        id: String,
        /// Default: the current directory.
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long)]
        title: Option<String>,
        /// The session's process; it is dropped once that process is gone.
        #[arg(long)]
        pid: Option<u32>,
        #[arg(long)]
        json: bool,
    },
    /// Remove a session from dbot mode.
    Detach {
        #[arg(long)]
        id: String,
    },
}

impl Session {
    pub(crate) fn run(self, paths: &Paths) -> ExitCode {
        match self {
            Self::Attach {
                harness,
                id,
                cwd,
                title,
                pid,
                json,
            } => {
                let cwd = match cwd.map_or_else(std::env::current_dir, std::fs::canonicalize) {
                    Ok(cwd) => cwd,
                    Err(e) => return fail(format_args!("bad --cwd: {e}")),
                };
                let req = json!({"op": "session_attach", "harness": harness, "id": id,
                    "cwd": cwd, "title": title, "pid": pid});
                match call(paths, &req) {
                    Ok(v) if json => println!("{v}"),
                    Ok(v) => println!("session {id}: dbot mode, {} active runs", v["runs"]),
                    Err(e) => return fail(e),
                }
            }
            Self::Detach { id } => {
                if let Err(e) = call(paths, &json!({"op": "session_detach", "id": id})) {
                    return fail(e);
                }
            }
        }
        ExitCode::SUCCESS
    }
}

/// The session whose agent started this command, set by the dbot-mode extension.
pub(crate) fn origin() -> Option<String> {
    std::env::var("DBOT_ORIGIN_SESSION")
        .ok()
        .filter(|s| !s.is_empty())
}

/// `omp:01a27901` for a mission started from a session, empty otherwise.
pub(crate) fn origin_label(snapshot: &Value, mission: &Value) -> String {
    let Some(id) = mission["origin"].as_str() else {
        return String::new();
    };
    let harness = snapshot["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["id"] == id)
        .and_then(|s| s["harness"].as_str())
        .unwrap_or("session");
    format!("{harness}:{}", short(id))
}

pub(crate) fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

/// `  dbot mode: omp:01a27901 (2 runs), …` for a one-line header, empty when there are none.
pub(crate) fn summary(snapshot: &Value) -> String {
    let list: Vec<String> = snapshot["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| {
            format!(
                "{}:{} ({} runs)",
                s["harness"].as_str().unwrap_or(""),
                short(s["id"].as_str().unwrap_or("")),
                s["runs"]
            )
        })
        .collect();
    if list.is_empty() {
        String::new()
    } else {
        format!("  dbot mode: {}", list.join(", "))
    }
}

/// The "sessions" section of `dbot status`; nothing when no session is in dbot mode.
pub(crate) fn print(snapshot: &Value) {
    let sessions = snapshot["sessions"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    if sessions.is_empty() {
        return;
    }
    println!("sessions (dbot mode):");
    for s in sessions {
        let title = s["title"]
            .as_str()
            .map_or(String::new(), |t| format!("  {t}"));
        println!(
            "  {} {}  {}  {} active run{}{title}",
            s["harness"].as_str().unwrap_or(""),
            s["id"].as_str().unwrap_or(""),
            s["cwd"].as_str().unwrap_or(""),
            s["runs"],
            if s["runs"] == 1 { "" } else { "s" },
        );
    }
}
