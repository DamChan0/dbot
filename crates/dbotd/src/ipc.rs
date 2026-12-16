//! Line-delimited JSON over a Unix socket. Each connection task parses requests and
//! forwards them to the actor; it never touches mission state itself.
use std::rc::Rc;

use dbot_core::{MissionId, SessionId, TaskId, WsId};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};

use crate::config::Difficulty;
use crate::workspace::{Effort, LeadAgent};

#[derive(Debug, Deserialize)]
pub struct RunRequest {
    pub title: Box<str>,
    pub cwd: Option<Box<str>>,
    pub workspace: Option<WsId>,
    pub agent: Option<LeadAgent>,
    pub model: Option<Box<str>>,
    pub difficulty: Option<Difficulty>,
    pub worker: Option<Box<str>>,
    #[serde(default)]
    pub worktree: bool,
    pub name: Option<Box<str>>,
    #[serde(default)]
    pub after: Vec<MissionId>,
    #[serde(default)]
    pub qa: bool,
    /// The first attachment is the spec supplied as `dbot run @file`.
    #[serde(default)]
    pub spec: bool,
    #[serde(default)]
    pub files: Vec<Box<str>>,
    /// The agent session this run was started from (`DBOT_ORIGIN_SESSION`).
    pub origin: Option<Box<str>>,
    /// MCP servers and skills to give the (otherwise slim) worker.
    #[serde(default)]
    pub mcp: Vec<Box<str>>,
    #[serde(default)]
    pub skills: Vec<Box<str>>,
}

#[derive(Debug, Deserialize)]
pub struct TodoEdit {
    pub id: u32,
    pub done: bool,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Req {
    Create {
        title: Box<str>,
        /// Absolute path of an existing directory; workers run there. Defaults to the
        /// workspace's folder.
        cwd: Option<Box<str>>,
        /// Not implemented; `true` is refused rather than silently ignored.
        #[serde(default)]
        isolate: bool,
        /// The workspace this mission belongs to (`w0`).
        workspace: Option<WsId>,
        /// The agent session this mission was started from (`DBOT_ORIGIN_SESSION`).
        origin: Option<Box<str>>,
        /// Every role of the mission runs on this agent (and `model`) instead of the
        /// configured defaults.
        agent: Option<Box<str>>,
        model: Option<Box<str>>,
        /// MCP servers and skills to give the (otherwise slim) workers.
        #[serde(default)]
        mcp: Vec<Box<str>>,
        #[serde(default)]
        skills: Vec<Box<str>>,
        /// Run only the review roles on this agent (and `review_model`).
        review_agent: Option<Box<str>>,
        review_model: Option<Box<str>>,
    },
    Run(RunRequest),
    Wait {
        /// Empty selects all unsettled solo runs.
        #[serde(default)]
        ids: Vec<MissionId>,
    },
    Workers,
    /// Registers (or refreshes) an agent session that is in dbot mode.
    #[serde(rename = "session_attach")]
    SessionAttach {
        harness: Box<str>,
        id: Box<str>,
        cwd: Box<str>,
        title: Option<Box<str>>,
        /// Process of the session; the session is dropped once it is gone.
        pid: Option<u32>,
    },
    #[serde(rename = "session_detach")]
    SessionDetach {
        id: Box<str>,
    },
    #[serde(rename = "ws_create")]
    WsCreate {
        name: Box<str>,
        cwd: Box<str>,
        /// Branch for a new git worktree of `cwd` (made when it does not exist yet).
        branch: Option<Box<str>>,
        #[serde(default)]
        notes: Box<str>,
        #[serde(default)]
        context_files: Vec<Box<str>>,
        lead_agent: Option<LeadAgent>,
        /// Empty or absent = the CLI's default model.
        model: Option<Box<str>>,
        effort: Option<Effort>,
    },
    #[serde(rename = "ws_update")]
    WsUpdate {
        id: WsId,
        name: Option<Box<str>>,
        notes: Option<Box<str>>,
        context_files: Option<Vec<Box<str>>>,
        lead_agent: Option<LeadAgent>,
        /// `""` clears the model.
        model: Option<Box<str>>,
        effort: Option<Effort>,
    },
    #[serde(rename = "ws_delete")]
    WsDelete {
        id: WsId,
    },
    /// One message to the workspace's lead.
    Chat {
        workspace: WsId,
        text: Box<str>,
        #[serde(default)]
        files: Vec<Box<str>>,
    },
    #[serde(rename = "chat_stop")]
    ChatStop {
        workspace: WsId,
    },
    #[serde(rename = "chat_history")]
    ChatHistory {
        workspace: WsId,
        /// At most 500; default 200.
        limit: Option<usize>,
    },
    /// AI usage limits (`omp usage -j`), cached; `refresh` bypasses the cache.
    Usage {
        #[serde(default)]
        refresh: bool,
    },
    /// Models the lead CLI offers (`omp models --json`), cached; `refresh` bypasses the
    /// cache.
    Models {
        #[serde(default)]
        refresh: bool,
    },
    /// The agent and model of the review roles. Without `agent`: read them. With it:
    /// set them in the config file and live (the next review task uses them; running
    /// tasks keep theirs). A set without `model` clears the model (the agent's default).
    Reviewer {
        agent: Option<Box<str>>,
        model: Option<Box<str>>,
    },
    /// The agent and model of the planner, recon, impl and QA verify/UI roles; same
    /// protocol as `Reviewer` (the next such task uses them).
    Worker {
        agent: Option<Box<str>>,
        model: Option<Box<str>>,
    },
    Snapshot,
    /// Moves finished missions (done, failed, cancelled) to history.
    Remove {
        missions: Vec<MissionId>,
    },
    /// The missions in history, newest first.
    History,
    Todo {
        mission: MissionId,
        edit: Option<TodoEdit>,
    },
    /// Snapshot once, then one event line per change.
    Subscribe,
    Approve {
        mission: MissionId,
    },
    Reject {
        mission: MissionId,
        /// Why; the next planner prompt gets it with the rejected plan.
        #[serde(default)]
        reason: Box<str>,
    },
    /// Run a failed, blocked or stuck task again.
    Retry {
        task: TaskId,
        /// Switch the task's mission to this agent (and its model) first.
        agent: Option<Box<str>>,
        model: Option<Box<str>>,
    },
    Answer {
        task: TaskId,
        text: Box<str>,
        /// Type into the session even though the task has no pending question.
        #[serde(default)]
        force: bool,
    },
    /// A message to running workers' inboxes (their sessions get a notice), or to a
    /// workspace's lead chat. One target: `task`, `lead` or `broadcast`.
    Send {
        task: Option<TaskId>,
        /// The lead of `workspace`, else of the sending task's workspace.
        #[serde(default)]
        lead: bool,
        workspace: Option<WsId>,
        /// Every running task of this mission except the sender.
        broadcast: Option<MissionId>,
        /// The sending worker's task (`DBOT_TASK`); absent = the user.
        from: Option<TaskId>,
        text: Box<str>,
        #[serde(default)]
        files: Vec<Box<str>>,
    },
    Cancel {
        mission: MissionId,
    },
    Tail {
        session: SessionId,
    },
    /// Bring the session's terminal to the front in its host app (Orca only).
    Open {
        session: SessionId,
    },
}

pub enum Reply {
    Line(String),
    Stream(String, mpsc::Receiver<Rc<str>>),
}

pub enum Call {
    Request {
        req: Box<Req>,
        reply: oneshot::Sender<Reply>,
    },
    WaitDisconnected,
}

pub fn error_line(msg: impl std::fmt::Display) -> String {
    serde_json::json!({ "ok": false, "error": msg.to_string() }).to_string()
}

pub async fn serve(stream: UnixStream, actor: mpsc::Sender<Call>) {
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::new(r);
    let mut line = String::new();
    loop {
        line.clear();
        match r.read_line(&mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Req>(&line) {
            Err(e) => Reply::Line(error_line(format_args!("bad request: {e}"))),
            Ok(req) => {
                let wait = matches!(req, Req::Wait { .. });
                let (tx, mut rx) = oneshot::channel();
                let req = Box::new(req);
                if actor.send(Call::Request { req, reply: tx }).await.is_err() {
                    return;
                }
                let reply = tokio::select! {
                    biased;
                    reply = &mut rx => reply,
                    // Requests are sequential. EOF or further input abandons a pending reply.
                    _ = r.fill_buf() => {
                        drop(rx);
                        if wait {
                            let _ = actor.send(Call::WaitDisconnected).await;
                        }
                        return;
                    }
                };
                match reply {
                    Ok(r) => r,
                    Err(_) => return,
                }
            }
        };
        match reply {
            Reply::Line(s) => {
                if w.write_all(s.as_bytes()).await.is_err() || w.write_all(b"\n").await.is_err() {
                    return;
                }
            }
            Reply::Stream(first, mut events) => {
                if w.write_all(first.as_bytes()).await.is_err() || w.write_all(b"\n").await.is_err()
                {
                    return;
                }
                loop {
                    let ev = tokio::select! {
                        _ = r.fill_buf() => return,
                        event = events.recv() => event,
                    };
                    let Some(ev) = ev else { return };
                    if w.write_all(ev.as_bytes()).await.is_err()
                        || w.write_all(b"\n").await.is_err()
                    {
                        return;
                    }
                }
            }
        }
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(data: &[u8], out: &mut String) {
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
}

pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for b in s.bytes().filter(|&b| b != b'=') {
        let v = B64.iter().position(|&x| x == b)? as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b64_roundtrip() {
        for (raw, enc) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"\xff\x00\x10hi", "/wAQaGk="),
        ] {
            let mut s = String::new();
            b64_encode(raw, &mut s);
            assert_eq!(s, enc);
            assert_eq!(b64_decode(&s).unwrap(), raw);
        }
        assert!(b64_decode("@@").is_none());
    }

    #[test]
    fn open_parses() {
        let r: Req = serde_json::from_str(r#"{"op":"open","session":3}"#).unwrap();
        assert!(matches!(r, Req::Open { session } if session.0 == 3));
    }
}
