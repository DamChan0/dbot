//! `dbot`: thin synchronous client for dbotd (plus `dbot daemon` to run it).

mod panel;
mod session;
mod skill;
mod solo;
mod watch;

use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::{Parser, Subcommand};
use dbotd::paths::Paths;
use serde_json::{Value, json};

#[derive(Parser)]
#[command(
    name = "dbot",
    about = "Delegate coding tasks and multi-phase missions"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the engine in the foreground.
    Daemon {
        #[arg(long, hide = true)]
        fake: bool,
    },
    /// Run a single task and collect its result.
    Run(solo::Run),
    /// Wait for solo runs to settle without polling.
    Wait {
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        ids: Vec<u16>,
        /// Wait for every currently unsettled solo run.
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// List persistent named workers.
    Workers {
        #[arg(long)]
        json: bool,
    },
    /// From within a worker, ask a question and wait for the answer.
    Ask { question: String },
    /// Manage missions.
    Mission {
        #[command(subcommand)]
        cmd: MissionCmd,
    },
    /// Move finished (done, failed, cancelled) missions to history.
    Remove {
        #[arg(required = true)]
        missions: Vec<u16>,
    },
    /// List the missions in history (newest first).
    History {
        #[arg(long)]
        json: bool,
    },
    /// Show missions and their tasks.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// List or change a mission's checklist.
    Todo {
        mission: u16,
        #[arg(long, conflicts_with = "undo", value_name = "ID")]
        done: Option<u32>,
        #[arg(long, value_name = "ID")]
        undo: Option<u32>,
    },
    #[command(hide = true)]
    Panel { after: Option<u64> },
    /// Approve a mission's plan.
    Approve { mission: u16 },
    /// Reject a mission's plan; the planner runs again with the reason.
    Reject {
        mission: u16,
        /// What to change; the next planner prompt includes it.
        reason: Option<String>,
    },
    /// Run a failed, blocked or stuck task again (a blocked mission resumes). After a
    /// usage limit, switch with --agent/--model: the mission (or a named worker) keeps it.
    Retry {
        task: u32,
        #[arg(long)]
        agent: Option<String>,
        /// Model for the agent; without --agent it stays on the task's agent.
        #[arg(long)]
        model: Option<String>,
    },
    /// Answer a worker's question.
    Answer {
        task: u32,
        text: String,
        /// Type into the session even if the task asked nothing.
        #[arg(long)]
        force: bool,
    },
    /// Message a running worker's inbox (TARGET = task id), the lead (TARGET = lead), or
    /// every running task of a mission (--broadcast MISSION, TEXT only). Inside a worker
    /// ($DBOT_TASK) the message says which task sent it.
    Send {
        /// TARGET TEXT, or TEXT with --broadcast.
        #[arg(num_args = 1..=2, required = true, value_name = "TARGET TEXT")]
        args: Vec<String>,
        #[arg(long, value_name = "MISSION")]
        broadcast: Option<u16>,
        /// The lead's workspace (w0); default: $DBOT_WORKSPACE, else the sender's.
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long = "file", value_name = "PATH")]
        files: Vec<String>,
    },
    /// Cancel a mission and stop its workers.
    Cancel { mission: u16 },
    /// Print the recent output of a PTY session.
    Tail { session: u32 },
    /// Live board of missions and tasks (approve, retry, cancel, attach); one snapshot
    /// when not on a terminal.
    Watch {
        /// Only this mission (all its tasks, even when done).
        #[arg(long)]
        mission: Option<u16>,
        /// Seconds between refreshes; daemon events refresh at once.
        #[arg(long, default_value_t = 2)]
        interval: u64,
    },
    /// Manage workspaces (a folder, its notes and its lead).
    Ws {
        #[command(subcommand)]
        cmd: WsCmd,
    },
    /// Talk to a workspace's lead; prints its reply.
    Chat {
        /// Workspace id (w0).
        workspace: String,
        text: String,
        #[arg(long = "file", value_name = "PATH")]
        files: Vec<String>,
    },
    /// Show AI usage limits.
    Usage {
        /// Skip the daemon's 2-minute cache.
        #[arg(long)]
        refresh: bool,
    },
    /// Show or change the agent and model that review missions' work. With AGENT: saves
    /// it to the config file and applies it to the next review task of every mission
    /// (running tasks and per-mission overrides are not affected).
    Reviewer {
        /// Agent to review with (omp, claude, codex, or one from [agents] in the config).
        agent: Option<String>,
        /// Model for that agent (default: its own).
        #[arg(long, requires = "agent")]
        model: Option<String>,
    },
    /// Show or change the agent and model that plan, recon and implement missions (and
    /// run their QA verify/UI checks). With AGENT: saves it to the config file and applies
    /// it to the next such task of every mission (running tasks and per-mission overrides
    /// are not affected).
    Worker {
        /// Agent to work with (omp, claude, codex, or one from [agents] in the config).
        agent: Option<String>,
        /// Model for that agent (default: its own).
        #[arg(long, requires = "agent")]
        model: Option<String>,
    },
    /// List the models the engine offers (omp's), one selector per line.
    Models {
        /// Skip the daemon's 10-minute cache.
        #[arg(long)]
        refresh: bool,
    },
    /// Manage the bundled agent skill.
    Skill(skill::Skill),
    /// Register agent sessions that are in dbot mode (used by `/dbot-mode`).
    Session {
        #[command(subcommand)]
        cmd: session::Session,
    },
}

#[derive(Subcommand)]
enum MissionCmd {
    /// Start a new mission.
    Create {
        title: String,
        /// Working directory for the workers (default: the workspace's, else the current one).
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Workspace id (w0); default: $DBOT_WORKSPACE.
        #[arg(long)]
        workspace: Option<String>,
        /// Run every role of the mission on this agent (omp, claude, codex) instead of the
        /// configured ones; no automatic switching happens afterwards.
        #[arg(long)]
        agent: Option<String>,
        /// Model for that agent (default: its own); needs --agent.
        #[arg(long, requires = "agent")]
        model: Option<String>,
        /// Run only the review roles (QA review) of the mission on this agent; --agent
        /// still moves every other role.
        #[arg(long)]
        review_agent: Option<String>,
        /// Model for --review-agent (default: its own); needs --review-agent.
        #[arg(long, requires = "review_agent")]
        review_model: Option<String>,
        /// Give the slim workers this MCP server from your harness config. Repeatable.
        #[arg(long = "mcp", value_name = "NAME")]
        mcp: Vec<String>,
        /// Give the slim workers this skill from your harness skills. Repeatable.
        #[arg(long = "skill", value_name = "NAME")]
        skills: Vec<String>,
        /// Not supported yet; refused.
        #[arg(long, hide = true)]
        isolate: bool,
    },
}

#[derive(Subcommand)]
enum WsCmd {
    /// Add a workspace.
    Create {
        name: String,
        /// Folder of the workspace (default: current directory).
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Work on this git branch in a new worktree (created when missing).
        #[arg(long)]
        branch: Option<String>,
        /// Notes every worker and the lead get.
        #[arg(long, default_value = "")]
        notes: String,
        /// File to read first; repeatable.
        #[arg(long = "context")]
        context: Vec<PathBuf>,
        /// Lead agent: omp, claude or codex.
        #[arg(long)]
        lead: Option<String>,
        /// Model of the lead and of the workers on the same CLI (default: the CLI's own).
        #[arg(long)]
        model: Option<String>,
        /// Reasoning effort: auto, low, medium or high.
        #[arg(long)]
        effort: Option<String>,
    },
    /// List workspaces.
    List,
    /// Remove a workspace (its folder or worktree is kept).
    Rm { id: String },
}

fn main() -> ExitCode {
    let paths = Paths::from_env();
    let req = match Cli::parse().cmd {
        Cmd::Skill(skill) => return skill.run(&paths.data, &paths.config),
        Cmd::Session { cmd } => return cmd.run(&paths),
        Cmd::Run(run) => return run.execute(&paths),
        Cmd::Wait { ids, json, .. } => return solo::wait(&paths, &ids, json, false),
        Cmd::Workers { json } => return solo::workers(&paths, json),
        Cmd::Panel { after } => return panel::run(&paths, after),
        Cmd::Ask { question } => {
            return match solo::ask(&question) {
                Ok(answer) => {
                    println!("{answer}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            };
        }
        Cmd::Daemon { fake } => {
            let cfg = match dbotd::config::load(&paths.config, fake) {
                Ok(c) => c,
                Err(e) => return fail(e),
            };
            return match dbotd::actor::run_blocking(cfg, paths) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            };
        }
        Cmd::Mission {
            cmd:
                MissionCmd::Create {
                    title,
                    cwd,
                    workspace,
                    agent,
                    model,
                    mcp,
                    skills,
                    review_agent,
                    review_model,
                    isolate,
                },
        } => {
            if isolate {
                return fail("--isolate is not supported yet");
            }
            let workspace = workspace.or_else(|| std::env::var("DBOT_WORKSPACE").ok());
            let cwd = match (cwd, &workspace) {
                // The daemon takes the workspace's folder.
                (None, Some(_)) => None,
                (cwd, _) => match cwd.map_or_else(std::env::current_dir, std::fs::canonicalize) {
                    Ok(c) => Some(c),
                    Err(e) => return fail(format_args!("bad --cwd: {e}")),
                },
            };
            json!({"op": "create", "title": title, "cwd": cwd, "workspace": workspace,
                "origin": session::origin(), "agent": agent, "model": model,
                "mcp": mcp, "skills": skills,
                "review_agent": review_agent, "review_model": review_model})
        }
        Cmd::Ws { cmd } => return ws(&paths, cmd),
        Cmd::Watch { mission, interval } => {
            return watch::run(&paths, mission, Duration::from_secs(interval.max(1)));
        }
        Cmd::Chat {
            workspace,
            text,
            files,
        } => return chat(&paths, &workspace, &text, &files),
        Cmd::Usage { refresh } => {
            return match call(&paths, &json!({"op": "usage", "refresh": refresh})) {
                Ok(v) => {
                    print_usage(&v);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            };
        }
        Cmd::Reviewer { agent, model } => {
            let req = json!({"op": "reviewer", "agent": agent, "model": model});
            return match call(&paths, &req) {
                Ok(v) => {
                    let r = &v["reviewer"];
                    let model = r["model"].as_str().filter(|m| !m.is_empty());
                    println!(
                        "reviewer: {} {}",
                        r["agent"].as_str().unwrap_or(""),
                        model.unwrap_or("(default model)")
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            };
        }
        Cmd::Worker { agent, model } => {
            let req = json!({"op": "worker", "agent": agent, "model": model});
            return match call(&paths, &req) {
                Ok(v) => {
                    let r = &v["worker"];
                    let model = r["model"].as_str().filter(|m| !m.is_empty());
                    println!(
                        "worker: {} {}",
                        r["agent"].as_str().unwrap_or(""),
                        model.unwrap_or("(default model)")
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            };
        }
        Cmd::Models { refresh } => {
            return match call(&paths, &json!({"op": "models", "refresh": refresh})) {
                Ok(v) => {
                    for m in v["models"].as_array().into_iter().flatten() {
                        println!("{}", m["selector"].as_str().unwrap_or_default());
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            };
        }
        Cmd::Status { json } => {
            return match call(&paths, &json!({"op": "snapshot"})) {
                Ok(v) if json => {
                    println!("{v}");
                    ExitCode::SUCCESS
                }
                Ok(v) => {
                    print_status(&v, &paths);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            };
        }
        Cmd::Todo {
            mission,
            done,
            undo,
        } => {
            let edit = done
                .or(undo)
                .map(|id| json!({"id": id, "done": done.is_some()}));
            return match call(
                &paths,
                &json!({"op": "todo", "mission": mission, "edit": edit}),
            ) {
                Ok(v) => {
                    for todo in v["todos"].as_array().into_iter().flatten() {
                        println!("{}", todo_line(todo));
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            };
        }
        Cmd::Approve { mission } => json!({"op": "approve", "mission": mission}),
        Cmd::Reject { mission, reason } => {
            json!({"op": "reject", "mission": mission, "reason": reason.unwrap_or_default()})
        }
        Cmd::Retry { task, agent, model } => {
            json!({"op": "retry", "task": task, "agent": agent, "model": model})
        }
        Cmd::Answer { task, text, force } => {
            json!({"op": "answer", "task": task, "text": text, "force": force})
        }
        Cmd::Send {
            mut args,
            broadcast,
            workspace,
            files,
        } => {
            let from = std::env::var("DBOT_TASK")
                .ok()
                .and_then(|t| t.parse::<u32>().ok());
            let text = args.pop().unwrap_or_default();
            let mut req = json!({"op": "send", "from": from, "text": text, "files": files});
            match (args.pop(), broadcast) {
                (None, Some(m)) => req["broadcast"] = json!(m),
                (Some(t), None) if t == "lead" => {
                    req["lead"] = json!(true);
                    let ws = workspace.or_else(|| std::env::var("DBOT_WORKSPACE").ok());
                    req["workspace"] = json!(ws);
                }
                (Some(t), None) => match t.parse::<u32>() {
                    Ok(t) => req["task"] = json!(t),
                    Err(_) => return fail(format_args!("bad target {t:?}: a task id or lead")),
                },
                _ => return fail("give TARGET TEXT, or TEXT with --broadcast MISSION"),
            }
            req
        }
        Cmd::Cancel { mission } => json!({"op": "cancel", "mission": mission}),
        Cmd::Remove { missions } => json!({"op": "remove", "missions": missions}),
        Cmd::History { json } => {
            return match call(&paths, &json!({"op": "history"})) {
                Ok(v) if json => {
                    println!("{}", v["history"]);
                    ExitCode::SUCCESS
                }
                Ok(v) => {
                    print_history(&v["history"]);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            };
        }
        Cmd::Tail { session } => {
            return match call(&paths, &json!({"op": "tail", "session": session})) {
                Ok(v) => {
                    let raw = dbotd::ipc::b64_decode(v["bytes"].as_str().unwrap_or_default())
                        .unwrap_or_default();
                    let _ = io::stdout().write_all(&raw);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            };
        }
    };
    match call(&paths, &req) {
        Ok(v) => {
            if let Some(m) = v["mission"].as_u64() {
                println!("mission {m}");
            }
            if let Some(seq) = v["seq"].as_u64() {
                println!("inbox {seq:04}");
            }
            for w in v["warnings"].as_array().into_iter().flatten() {
                eprintln!("dbot: warning: {}", w.as_str().unwrap_or_default());
            }
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

fn ws(paths: &Paths, cmd: WsCmd) -> ExitCode {
    let req = match cmd {
        WsCmd::Create {
            name,
            cwd,
            branch,
            notes,
            context,
            lead,
            model,
            effort,
        } => {
            let cwd = match cwd.map_or_else(std::env::current_dir, std::fs::canonicalize) {
                Ok(c) => c,
                Err(e) => return fail(format_args!("bad --cwd: {e}")),
            };
            // Relative paths would be resolved in the daemon's folder.
            let context: Vec<_> = context
                .into_iter()
                .map(|f| std::fs::canonicalize(&f).unwrap_or(f))
                .collect();
            json!({"op": "ws_create", "name": name, "cwd": cwd, "branch": branch,
                   "notes": notes, "context_files": context, "lead_agent": lead,
                   "model": model, "effort": effort})
        }
        WsCmd::List => {
            return match call(paths, &json!({"op": "snapshot"})) {
                Ok(v) => {
                    if v["workspaces"].as_array().is_none_or(Vec::is_empty) {
                        println!("no workspaces");
                    }
                    print_workspaces(&v);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            };
        }
        WsCmd::Rm { id } => json!({"op": "ws_delete", "id": id}),
    };
    match call(paths, &req) {
        Ok(v) => {
            match v["workspace"]["id"].as_str() {
                Some(id) => println!(
                    "workspace {id}  {}",
                    v["workspace"]["cwd"].as_str().unwrap_or("")
                ),
                None => println!("{}", v["note"].as_str().unwrap_or("ok")),
            }
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

/// Sends the message, then prints the lead's replies until it is idle again.
fn chat(paths: &Paths, workspace: &str, text: &str, files: &[String]) -> ExitCode {
    match chat_inner(paths, workspace, text, files) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

fn chat_inner(paths: &Paths, workspace: &str, text: &str, files: &[String]) -> Result<(), String> {
    // Subscribed before sending, so no reply is missed.
    let mut sub = connect(paths)?;
    writeln!(sub, "{}", json!({"op": "subscribe"})).map_err(|e| e.to_string())?;
    let mut sub = BufReader::new(sub);
    let mut line = String::new();
    sub.read_line(&mut line).map_err(|e| e.to_string())?; // snapshot
    call(
        paths,
        &json!({"op": "chat", "workspace": workspace, "text": text, "files": files}),
    )?;
    let mut busy_seen = false;
    loop {
        line.clear();
        if sub.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            return Err("the daemon closed the connection".into());
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if v["workspace"] != workspace {
            continue;
        }
        match v["t"].as_str() {
            Some("Chat") if v["msg"]["role"] != "user" => {
                let role = v["msg"]["role"].as_str().unwrap_or("");
                let text = v["msg"]["text"].as_str().unwrap_or("");
                if role == "lead" {
                    println!("{text}");
                } else {
                    println!("[{role}] {text}");
                }
            }
            Some("LeadBusy") if v["busy"] == true => busy_seen = true,
            Some("LeadBusy") if busy_seen && v["queued"] == 0 => return Ok(()),
            _ => {}
        }
    }
}

fn fail(e: impl std::fmt::Display) -> ExitCode {
    eprintln!("dbot: {e}");
    ExitCode::FAILURE
}

/// Connects, starting a background daemon if none is running.
fn connect(paths: &Paths) -> Result<UnixStream, String> {
    if let Ok(s) = UnixStream::connect(&paths.socket) {
        return Ok(s);
    }
    // A broken config would only show up in the daemon log.
    dbotd::config::load(&paths.config, false)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&paths.state).map_err(|e| e.to_string())?;
    let log = paths.state.join("dbotd.log");
    let err = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .map_err(|e| e.to_string())?;
    let mut child = Command::new(exe)
        // The daemon outlives the session that happened to start it.
        .env_remove("DBOT_ORIGIN_SESSION")
        .arg("daemon")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(err)
        .process_group(0)
        .spawn()
        .map_err(|e| format!("cannot start daemon: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        std::thread::sleep(Duration::from_millis(50));
        if let Ok(s) = UnixStream::connect(&paths.socket) {
            return Ok(s);
        }
        if matches!(child.try_wait(), Ok(Some(_))) || Instant::now() > deadline {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            let last = text.lines().last().unwrap_or_default();
            return Err(format!(
                "daemon did not start ({last}); see {}",
                log.display()
            ));
        }
    }
}

fn call(paths: &Paths, req: &Value) -> Result<Value, String> {
    let mut s = connect(paths)?;
    writeln!(s, "{req}").map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(s)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&line).map_err(|e| format!("bad reply: {e}"))?;
    if v["ok"] == false {
        return Err(v["error"].as_str().unwrap_or("error").to_string());
    }
    Ok(v)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn resets_in(at_ms: u64) -> String {
    let mins = at_ms.saturating_sub(now_ms()) / 60_000;
    format!("resets in {}h{:02}m", mins / 60, mins % 60)
}

/// What to tell the user about a task blocked on a usage limit: the limit, then the
/// other agent/model pairs with headroom (best first) and the command for each. Empty
/// when `limit` is not a usage limit.
pub(crate) fn guide_lines(limit: &Value) -> Vec<String> {
    if !limit.is_object() {
        return Vec::new();
    }
    let s = |k: &str| limit[k].as_str().unwrap_or("");
    let mut out = vec![format!(
        "usage limit: {} {}{}",
        if s("provider").is_empty() {
            "?"
        } else {
            s("provider")
        },
        if s("model").is_empty() {
            s("agent")
        } else {
            s("model")
        },
        limit["resets"]
            .as_str()
            .map_or(String::new(), |r| format!(" (resets {r})")),
    )];
    let alts = limit["alternatives"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    if alts.is_empty() {
        out.push("no other agent/model has headroom now; retry after the reset".into());
    } else {
        out.push("retry with another model (below 90% used, best first):".into());
    }
    for a in alts {
        out.push(format!(
            "  {:>5.1}%  {}  {}",
            a["used"].as_f64().unwrap_or(0.0),
            a["resets_at"].as_u64().map_or(String::new(), resets_in),
            a["command"].as_str().unwrap_or(""),
        ));
    }
    out
}

fn print_usage(v: &Value) {
    for i in v["items"].as_array().into_iter().flatten() {
        let reset = i["resets_at"].as_u64().map_or(String::new(), resets_in);
        println!(
            "{:<14} {:<24} {:>5.1}%  {reset}  {}",
            i["provider"].as_str().unwrap_or(""),
            i["label"].as_str().unwrap_or(""),
            i["used"].as_f64().unwrap_or(0.0),
            i["account"].as_str().unwrap_or(""),
        );
    }
}

fn print_workspaces(v: &Value) {
    for w in v["workspaces"].as_array().into_iter().flatten() {
        let s = |k: &str| w[k].as_str().unwrap_or("");
        let branch = w["branch"]
            .as_str()
            .map_or(String::new(), |b| format!(" [{b}]"));
        let mut tail = if w["busy"] == true {
            format!("  lead busy, {} queued", w["queued"])
        } else {
            String::new()
        };
        if !matches!(s("effort"), "" | "auto") {
            tail = format!("  effort: {}{tail}", s("effort"));
        }
        if !s("model").is_empty() {
            tail = format!("  model: {}{tail}", s("model"));
        }
        println!(
            "{} {}{branch}  {}  lead: {}{tail}",
            s("id"),
            s("name"),
            s("cwd"),
            s("lead_agent")
        );
    }
}

fn todo_line(todo: &Value) -> String {
    let check = if todo["done"] == true { "x" } else { " " };
    let text = dbotd::backend::plain_tail(todo["text"].as_str().unwrap_or("").as_bytes());
    format!(
        "- [{check}] {}  {}",
        todo["id"],
        text.lines().next().unwrap_or("")
    )
}

fn todo_progress(m: &Value) -> (usize, usize) {
    let todos = m["todos"].as_array().map_or(&[][..], Vec::as_slice);
    (
        todos.iter().filter(|t| t["done"] == true).count(),
        todos.len(),
    )
}

fn print_history(history: &Value) {
    let missions = history.as_array().map_or(&[][..], Vec::as_slice);
    if missions.is_empty() {
        println!("no missions in history");
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    for m in missions {
        let (done, total) = todo_progress(m);
        let phase = if m["cancelled"] == true {
            "cancelled"
        } else {
            m["phase"].as_str().unwrap_or("")
        };
        let age = m["finished"]
            .as_u64()
            .map_or_else(String::new, |ms| ago(now.saturating_sub(ms / 1000)));
        println!(
            "#{} {}  [{phase}]  {done}/{total} todos  {age}",
            m["id"],
            m["title"]
                .as_str()
                .unwrap_or("")
                .lines()
                .next()
                .unwrap_or("")
        );
    }
}

fn ago(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s ago"),
        60..3600 => format!("{}m ago", secs / 60),
        3600..86400 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86400),
    }
}

fn print_status(v: &Value, paths: &Paths) {
    let empty = Vec::new();
    let missions = v["missions"].as_array().unwrap_or(&empty);
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    println!("backend: {}", s(&v["backend"]));
    let reviewer = |r: &Value| {
        let model = r["model"].as_str().filter(|m| !m.is_empty());
        format!("{} {}", s(&r["agent"]), model.unwrap_or("(default model)"))
    };
    println!("worker: {}", reviewer(&v["worker"]));
    println!("reviewer: {}", reviewer(&v["reviewer"]));
    print_workspaces(v);
    session::print(v);
    if missions.is_empty() {
        println!("no missions");
    }
    for m in missions {
        let (done, total) = todo_progress(m);
        println!(
            "#{} {}  [{} round {}{}]  {done}/{total} todos  {}{}{}",
            m["id"],
            s(&m["title"]),
            s(&m["phase"]),
            m["round"],
            if m["cancelled"] == true {
                ", cancelled"
            } else {
                ""
            },
            s(&m["cwd"]),
            m["workspace"]
                .as_str()
                .map_or(String::new(), |w| format!("  ({w})")),
            Some(session::origin_label(v, m))
                .filter(|l| !l.is_empty())
                .map_or(String::new(), |l| format!("  from {l}")),
        );
        if m["reviewer"].is_object() {
            println!("   reviewer: {}", reviewer(&m["reviewer"]));
        }
        if s(&m["phase"]) == "plan_review" {
            for (i, sl) in m["slices"].as_array().unwrap_or(&empty).iter().enumerate() {
                println!(
                    "   slice {i}: {} files {} deps {}",
                    s(&sl["name"]),
                    sl["files"],
                    sl["deps"]
                );
            }
            println!(
                "   plan ready: dbot approve {}  |  dbot reject {} \"what to change\"",
                m["id"], m["id"]
            );
        }
        for t in m["tasks"].as_array().unwrap_or(&empty) {
            let slice = t["slice"]
                .as_u64()
                .map(|x| format!(" #{x}"))
                .unwrap_or_default();
            let place = match (t["terminal"].as_str(), t["session"].as_u64()) {
                (Some(term), _) => format!(" terminal {term}"),
                (None, Some(x)) => format!(" session {x}"),
                (None, None) => String::new(),
            };
            println!(
                "   task {} {}{} r{}: {}{}  {}",
                t["id"],
                s(&t["role"]),
                slice,
                t["round"],
                s(&t["status"]),
                place,
                t["result"]["summary"]
                    .as_str()
                    .or(t["reason"].as_str())
                    .unwrap_or(""),
            );
            if let Some(q) = t["ask"].as_str() {
                println!("      asks: {q}  (dbot answer {} \"...\")", t["id"]);
            }
            for l in guide_lines(&t["usage_limit"]) {
                println!("      {l}");
            }
            let status = s(&t["status"]);
            if ["stalled", "blocked", "failed", "retried"].contains(&status.as_str())
                && let (Some(mi), Some(ti)) = (m["id"].as_u64(), t["id"].as_u64())
            {
                if t["result"].is_object()
                    && let Some(r) = t["reason"].as_str()
                {
                    println!("      reason: {r}");
                }
                for l in tail_lines(paths, mi, ti, 3) {
                    println!("      | {l}");
                }
            }
        }
    }
}

/// The last `n` lines of the `tail.txt` the engine saved for a troubled task.
fn tail_lines(paths: &Paths, mission: u64, task: u64, n: usize) -> Vec<String> {
    let path = paths
        .missions()
        .join(format!("{mission}/tasks/{task}/tail.txt"));
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..]
        .iter()
        .map(|l| l.to_string())
        .collect()
}
