use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc;

use clap::Args;
use dbotd::paths::Paths;
use notify::{RecursiveMode, Watcher};
use serde_json::{Value, json};

use super::{call, fail};

#[derive(Args)]
pub(crate) struct Run {
    /// Task description or @path/to/spec.md.
    task: String,
    /// Working directory (defaults to the workspace directory or the current directory).
    #[arg(long)]
    cwd: Option<PathBuf>,
    #[arg(long)]
    workspace: Option<String>,
    #[arg(long, value_parser = ["omp", "claude", "codex"])]
    agent: Option<String>,
    #[arg(long)]
    model: Option<String>,
    #[arg(long, value_parser = ["simple", "moderate", "complex"])]
    difficulty: Option<String>,
    /// Queue on a named worker, retaining its conversation across runs.
    #[arg(long)]
    worker: Option<String>,
    #[arg(long, value_parser = ["new"])]
    worktree: Option<String>,
    /// Branch name for the new worktree.
    #[arg(long, requires = "worktree")]
    name: Option<String>,
    /// Run only after this run or mission finishes successfully. Repeatable.
    #[arg(long)]
    after: Vec<u16>,
    #[arg(long)]
    qa: bool,
    /// Give the slim worker this MCP server from your harness config. Repeatable.
    #[arg(long = "mcp", value_name = "NAME")]
    mcp: Vec<String>,
    /// Give the slim worker this skill from your harness skills. Repeatable.
    #[arg(long = "skill", value_name = "NAME")]
    skills: Vec<String>,
    #[arg(long = "file", value_name = "PATH")]
    files: Vec<PathBuf>,
    /// Print the run id immediately without waiting.
    #[arg(long)]
    detach: bool,
    #[arg(long)]
    json: bool,
}

impl Run {
    pub(crate) fn execute(self, paths: &Paths) -> ExitCode {
        match self.start(paths) {
            Ok(id) if self.detach => {
                println!("{id}");
                ExitCode::SUCCESS
            }
            Ok(id) => wait(paths, &[id], self.json, true),
            Err(e) => fail(e),
        }
    }

    fn start(&self, paths: &Paths) -> Result<u16, String> {
        let workspace = self
            .workspace
            .clone()
            .or_else(|| std::env::var("DBOT_WORKSPACE").ok());
        let cwd = match (&self.cwd, &workspace) {
            (None, Some(_)) => None,
            (cwd, _) => Some(
                cwd.as_ref()
                    .map_or_else(std::env::current_dir, fs::canonicalize)
                    .map_err(|e| format!("bad --cwd: {e}"))?,
            ),
        };
        let (title, spec) = if let Some(spec) = self.task.strip_prefix('@') {
            let spec = Path::new(spec);
            let name = spec.file_name().ok_or("give a task spec after @")?;
            (
                format!(
                    "Follow the attached task specification {}",
                    name.to_string_lossy()
                ),
                Some(spec),
            )
        } else {
            (self.task.clone(), None)
        };
        let files = spec
            .into_iter()
            .chain(self.files.iter().map(PathBuf::as_path))
            .map(std::path::absolute)
            .collect::<io::Result<Vec<_>>>()
            .map_err(|e| format!("attachment: {e}"))?;
        let value = call(
            paths,
            &json!({
                "op": "run", "title": title, "cwd": cwd, "workspace": workspace, "agent": self.agent,
                "model": self.model, "difficulty": self.difficulty, "worker": self.worker,
                "worktree": self.worktree.is_some(), "name": self.name, "after": self.after,
                "qa": self.qa, "files": files, "mcp": self.mcp, "skills": self.skills,
                "spec": spec.is_some(), "origin": super::session::origin(),
            }),
        )?;
        value["mission"]
            .as_u64()
            .and_then(|id| id.try_into().ok())
            .ok_or("daemon did not return a run id".into())
    }
}

pub(crate) fn wait(paths: &Paths, ids: &[u16], json: bool, single: bool) -> ExitCode {
    let reply = match call(paths, &json!({"op": "wait", "ids": ids})) {
        Ok(value) => value,
        Err(e) => return fail(e),
    };
    let Some(runs) = reply["runs"].as_array() else {
        return fail("daemon did not return run results");
    };
    let code = runs
        .iter()
        .map(|run| match run["result"]["status"].as_str() {
            Some("done") => 0,
            Some("blocked") => 2,
            _ => 1,
        })
        .max()
        .unwrap_or(0);
    if single {
        let Some(run) = runs.first() else {
            return fail("daemon did not return the run result");
        };
        let mut result = run["result"].clone();
        if json && run["usage_limit"].is_object() {
            result["usage_limit"] = run["usage_limit"].clone();
        }
        print_result(&result, json);
        if !json {
            print_guide(run);
        }
    } else if json {
        println!("{}", reply["runs"]);
    } else {
        for run in runs {
            println!(
                "run {}{}",
                run["id"],
                if run["cancelled"] == true {
                    " (cancelled)"
                } else {
                    ""
                }
            );
            print_result(&run["result"], false);
            print_guide(run);
        }
    }
    ExitCode::from(code)
}

/// Under a run that stopped on a usage limit: the alternatives, so the caller asks the
/// user which to retry with.
fn print_guide(run: &Value) {
    for l in super::guide_lines(&run["usage_limit"]) {
        println!("{l}");
    }
}

fn print_result(result: &Value, json: bool) {
    if json {
        println!("{result}");
    } else {
        println!("{result:#}");
    }
}

pub(crate) fn workers(paths: &Paths, json: bool) -> ExitCode {
    match call(paths, &json!({"op": "workers"})) {
        Ok(v) if json => println!("{}", v["workers"]),
        Ok(v) => {
            for w in v["workers"].as_array().into_iter().flatten() {
                let field = |key: &str| w[key].as_str().unwrap_or("");
                let model = field("model");
                println!(
                    "{}  {}  {}  {}  last run: {}",
                    field("name"),
                    field("agent"),
                    if model.is_empty() { "default" } else { model },
                    if w["busy"] == true { "busy" } else { "idle" },
                    w["last_run"]
                );
            }
        }
        Err(e) => return fail(e),
    }
    ExitCode::SUCCESS
}

pub(crate) fn ask(question: &str) -> Result<String, String> {
    if question.trim().is_empty() || question.len() > 64 * 1024 {
        return Err("the question must be nonempty and at most 64 KiB".into());
    }
    let dir = std::env::var_os("DBOT_TASK_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_dir())
        .ok_or("dbot ask must run inside a worker ($DBOT_TASK_DIR)")?;
    ask_in(&dir, question).map_err(|e| format!("waiting for an answer: {e}"))
}

fn ask_in(dir: &Path, question: &str) -> io::Result<String> {
    let lock = File::create(dir.join("ask.lock"))?;
    lock.try_lock()
        .map_err(|e| io::Error::other(format!("another dbot ask is running: {e}")))?;
    let ask = dir.join("ask.json");
    if ask.exists() {
        return Err(io::Error::other("a question is already pending"));
    }
    let answer = dir.join("answer.json");
    if let Err(e) = fs::remove_file(&answer)
        && e.kind() != io::ErrorKind::NotFound
    {
        return Err(e);
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let wake = match &event {
            Ok(ev) => {
                !ev.kind.is_access()
                    && ev
                        .paths
                        .iter()
                        .any(|p| p.file_name().is_some_and(|n| n == "answer.json"))
            }
            Err(_) => true,
        };
        if wake {
            let _ = tx.try_send(event.map(|_| ()));
        }
    })
    .map_err(io::Error::other)?;
    watcher
        .watch(dir, RecursiveMode::NonRecursive)
        .map_err(io::Error::other)?;
    let tmp = dir.join("ask.json.tmp");
    let mut file = OpenOptions::new().create_new(true).write(true).open(&tmp)?;
    let result = (|| {
        writeln!(file, "{}", json!({"question": question, "helper": true}))?;
        drop(file);
        fs::rename(&tmp, &ask)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result?;
    loop {
        match fs::read(&answer) {
            Ok(bytes) => return Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        rx.recv()
            .map_err(io::Error::other)?
            .map_err(io::Error::other)?;
    }
}
