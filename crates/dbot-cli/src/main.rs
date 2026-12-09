//! `dbot`: thin synchronous client for dbotd (plus `dbot daemon` to run it).

use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use dbotd::paths::Paths;
use serde_json::{Value, json};

#[derive(Parser)]
#[command(
    name = "dbot",
    about = "Run coding missions with a team of agent workers"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the engine in the foreground.
    Daemon {
        /// Use the scripted fake worker instead of real agents.
        #[arg(long)]
        fake: bool,
    },
    /// Manage missions.
    Mission {
        #[command(subcommand)]
        cmd: MissionCmd,
    },
    /// Show missions and their tasks.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Approve a mission's plan.
    Approve { mission: u16 },
    /// Reject a mission's plan; the planner runs again with the reason.
    Reject {
        mission: u16,
        /// What to change; the next planner prompt includes it.
        reason: Option<String>,
    },
    /// Run a failed, blocked or stuck task again (a blocked mission resumes).
    Retry { task: u32 },
    /// Answer a worker's question (types it into its session).
    Answer {
        task: u32,
        text: String,
        /// Type into the session even if the task asked nothing.
        #[arg(long)]
        force: bool,
    },
    /// Cancel a mission and stop its workers.
    Cancel { mission: u16 },
    /// Print the recent output of a PTY session.
    Tail { session: u32 },
}

#[derive(Subcommand)]
enum MissionCmd {
    /// Start a new mission.
    Create {
        title: String,
        /// Working directory for the workers (default: current directory).
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Not supported yet; refused.
        #[arg(long, hide = true)]
        isolate: bool,
    },
}

fn main() -> ExitCode {
    let paths = Paths::from_env();
    let req = match Cli::parse().cmd {
        Cmd::Daemon { fake } => {
            let mut cfg = match dbotd::config::load(&paths.config) {
                Ok(c) => c,
                Err(e) => return fail(e),
            };
            if fake {
                cfg.use_fake();
            }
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
                    isolate,
                },
        } => {
            if isolate {
                return fail("--isolate is not supported yet");
            }
            let cwd = match cwd.map_or_else(std::env::current_dir, std::fs::canonicalize) {
                Ok(c) => c,
                Err(e) => return fail(format_args!("bad --cwd: {e}")),
            };
            json!({"op": "create", "title": title, "cwd": cwd})
        }
        Cmd::Status { json } => {
            return match call(&paths, &json!({"op": "snapshot"})) {
                Ok(v) if json => {
                    println!("{v}");
                    ExitCode::SUCCESS
                }
                Ok(v) => {
                    print_status(&v);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            };
        }
        Cmd::Approve { mission } => json!({"op": "approve", "mission": mission}),
        Cmd::Reject { mission, reason } => {
            json!({"op": "reject", "mission": mission, "reason": reason.unwrap_or_default()})
        }
        Cmd::Retry { task } => json!({"op": "retry", "task": task}),
        Cmd::Answer { task, text, force } => {
            json!({"op": "answer", "task": task, "text": text, "force": force})
        }
        Cmd::Cancel { mission } => json!({"op": "cancel", "mission": mission}),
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
            for w in v["warnings"].as_array().into_iter().flatten() {
                eprintln!("dbot: warning: {}", w.as_str().unwrap_or_default());
            }
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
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
    dbotd::config::load(&paths.config)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&paths.state).map_err(|e| e.to_string())?;
    let log = paths.state.join("dbotd.log");
    let err = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .map_err(|e| e.to_string())?;
    let mut child = Command::new(exe)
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

fn print_status(v: &Value) {
    let empty = Vec::new();
    let missions = v["missions"].as_array().unwrap_or(&empty);
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    println!("backend: {}", s(&v["backend"]));
    if missions.is_empty() {
        println!("no missions");
    }
    for m in missions {
        println!(
            "#{} {}  [{} round {}{}]  {}",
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
        );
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
            let session = t["session"]
                .as_u64()
                .map(|x| format!(" session {x}"))
                .unwrap_or_default();
            println!(
                "   task {} {}{} r{}: {}{}  {}",
                t["id"],
                s(&t["role"]),
                slice,
                t["round"],
                s(&t["status"]),
                session,
                s(&t["result"]["summary"]),
            );
            if let Some(q) = t["ask"].as_str() {
                println!("      asks: {q}  (dbot answer {} \"...\")", t["id"]);
            }
        }
    }
}
