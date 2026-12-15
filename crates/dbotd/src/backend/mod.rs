//! Session backends, enum-dispatched (no trait objects).

pub mod herdr;
pub mod orca;
pub mod pty;
pub mod ring;

use std::io;
use std::path::Path;
use std::time::Instant;

use dbot_core::{BackendKind, SessionId};
use tokio::sync::mpsc;

use crate::config::{BackendChoice, Config};
use crate::paths::Paths;
pub use herdr::HerdrBackend;
pub use orca::OrcaBackend;
pub use pty::PtyBackend;

pub struct SpawnSpec<'a> {
    /// Agent argv; `prompt` is appended as the last argument.
    pub cmd: &'a [Box<str>],
    pub cwd: &'a Path,
    /// A short instruction pointing at the prompt file (argv is visible in `ps` and
    /// limited in size).
    pub prompt: &'a str,
    pub title: &'a str,
    pub env: &'a [(&'a str, String)],
}

#[derive(Debug)]
pub enum BackendMsg {
    Output(SessionId, Box<[u8]>),
    /// How the worker ended: "exited with code 1", "was killed by signal (Terminated)".
    Exited(SessionId, Box<str>),
}

/// What the engine can tell about a session without disturbing it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Probe {
    /// `None`: the backend cannot tell right now (Orca unreachable).
    pub alive: Option<bool>,
    /// When the session last printed, if the backend knows.
    pub last_output: Option<Instant>,
}

impl Probe {
    pub const DEAD: Probe = Probe {
        alive: Some(false),
        last_output: None,
    };
}

/// Lines and bytes of output kept in a troubled task's `tail.txt`.
const TAIL_LINES: usize = 40;
const TAIL_BYTES: usize = 4096;

/// The last `TAIL_LINES` lines of terminal output as plain text, at most `TAIL_BYTES`:
/// escape sequences and control characters dropped, a line redrawn after `\r` keeps only
/// its last version.
pub fn plain_tail(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let mut out = String::with_capacity(text.len());
    let mut line = 0;
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\x1b' => match it.next() {
                // CSI: parameters up to a final byte in @..~.
                Some('[') => {
                    for c in it.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                // OSC, DCS, APC, PM: up to BEL or ESC \.
                Some(']' | 'P' | '_' | '^') => {
                    while let Some(c) = it.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' {
                            it.next();
                            break;
                        }
                    }
                }
                // Charset selection takes one more byte.
                Some('(' | ')' | '*' | '+') => {
                    it.next();
                }
                _ => {}
            },
            '\n' => {
                out.push('\n');
                line = out.len();
            }
            '\r' if it.peek() != Some(&'\n') => out.truncate(line),
            '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    let text = out.trim_end();
    let mut start = text
        .rmatch_indices('\n')
        .nth(TAIL_LINES - 1)
        .map_or(0, |(i, _)| i + 1);
    start = start.max(text.len().saturating_sub(TAIL_BYTES));
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

pub enum Backend {
    Pty(PtyBackend),
    Orca(OrcaBackend),
    Herdr(HerdrBackend),
}

impl Backend {
    /// `auto`: herdr-core if its server answers, else Orca if its runtime is reachable
    /// (either way the user sees the sessions), else PTY.
    pub fn detect(cfg: &Config, paths: &Paths) -> Self {
        let choice = match cfg.backend {
            BackendChoice::Auto if herdr::running() => BackendChoice::Herdr,
            BackendChoice::Auto if orca::running() => BackendChoice::Orca,
            BackendChoice::Auto => BackendChoice::Pty,
            c => c,
        };
        match choice {
            BackendChoice::Herdr => Backend::Herdr(HerdrBackend::new(herdr::HC.into())),
            BackendChoice::Orca => Backend::Orca(OrcaBackend::new(paths.state.join("sessions"))),
            _ => Backend::Pty(PtyBackend::new(cfg.ring_bytes)),
        }
    }

    pub fn kind(&self) -> BackendKind {
        match self {
            Backend::Pty(_) => BackendKind::Pty,
            Backend::Orca(_) => BackendKind::Orca,
            Backend::Herdr(_) => BackendKind::Herdr,
        }
    }

    pub async fn spawn(
        &mut self,
        s: SessionId,
        spec: &SpawnSpec<'_>,
        tx: mpsc::Sender<BackendMsg>,
    ) -> io::Result<()> {
        match self {
            Backend::Pty(b) => b.spawn(s, spec, tx),
            Backend::Orca(b) => b.spawn(s, spec).await,
            Backend::Herdr(b) => b.spawn(s, spec).await,
        }
    }

    pub async fn send(&mut self, s: SessionId, text: &str) -> io::Result<()> {
        match self {
            Backend::Pty(b) => b.send(s, text),
            Backend::Orca(b) => b.send(s, text).await,
            Backend::Herdr(b) => b.send(s, text).await,
        }
    }

    /// Ends the worker; PTY and herdr output stays readable with `tail`.
    pub async fn stop(&mut self, s: SessionId) -> io::Result<()> {
        match self {
            Backend::Pty(b) => b.stop(s),
            Backend::Orca(b) => b.stop(s).await,
            Backend::Herdr(b) => b.stop(s).await,
        }
    }

    /// Stop for a cancelled mission: herdr terminals are removed too.
    pub async fn discard(&mut self, s: SessionId) -> io::Result<()> {
        match self {
            Backend::Herdr(b) => b.discard(s).await,
            b => b.stop(s).await,
        }
    }

    /// Ends the worker and frees what the engine keeps for it. Orca tabs and herdr
    /// terminals stay open for the user to read.
    pub fn release(&mut self, s: SessionId) -> io::Result<()> {
        match self {
            Backend::Pty(b) => b.release(s),
            Backend::Orca(_) | Backend::Herdr(_) => Ok(()),
        }
    }

    /// Backend terminal handle, persisted so a restarted engine can reach the session.
    pub fn handle(&self, s: SessionId) -> Option<Box<str>> {
        match self {
            Backend::Pty(_) => None,
            Backend::Orca(b) => b.handle(s).ok().map(Into::into),
            Backend::Herdr(b) => b.handle(s).ok().map(Into::into),
        }
    }

    pub fn restore(&mut self, s: SessionId, handle: &str) {
        match self {
            Backend::Pty(_) => {}
            Backend::Orca(b) => b.restore(s, handle),
            Backend::Herdr(b) => b.restore(s, handle),
        }
    }

    /// Shows the session's terminal in its host app; only Orca has one.
    pub async fn open(&self, s: SessionId) -> io::Result<()> {
        match self {
            Backend::Pty(_) => Err(io::Error::other("not an Orca terminal")),
            Backend::Orca(b) => b.open(s).await,
            Backend::Herdr(b) => Err(io::Error::other(format!(
                "watch it with `hc attach {}`",
                b.handle(s)?
            ))),
        }
    }

    /// Records worker output into the session's ring (PTY only).
    pub fn output(&mut self, s: SessionId, bytes: &[u8]) {
        if let Backend::Pty(b) = self {
            b.output(s, bytes);
        }
    }

    pub fn exited(&mut self, s: SessionId) {
        if let Backend::Pty(b) = self {
            b.exited(s);
        }
    }

    /// The session's output kept so far (herdr: screen plus 1000 lines of history).
    pub async fn tail(&self, s: SessionId, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Backend::Pty(b) => b.tail(s, out),
            Backend::Orca(_) => Err(io::Error::other(
                "the session runs in an Orca tab; read its output there",
            )),
            Backend::Herdr(b) => b.read(s, 1000, out).await,
        }
    }

    /// Liveness of each session, in order. Orca and herdr answer all with one call.
    pub async fn probe(&mut self, sessions: &[SessionId]) -> Vec<Probe> {
        match self {
            Backend::Pty(b) => sessions.iter().map(|&s| b.probe(s)).collect(),
            Backend::Orca(b) => b.probe(sessions).await,
            Backend::Herdr(b) => b.probe(sessions).await,
        }
    }

    /// The session's recent output as plain text (see `plain_tail`).
    pub async fn recent(&self, s: SessionId) -> io::Result<String> {
        let mut raw = Vec::new();
        match self {
            Backend::Pty(b) => b.tail(s, &mut raw)?,
            Backend::Orca(b) => b.recent(s, TAIL_LINES, &mut raw).await?,
            Backend::Herdr(b) => b.read(s, TAIL_LINES, &mut raw).await?,
        }
        Ok(plain_tail(&raw))
    }
}

#[cfg(test)]
mod tests {
    use super::plain_tail;

    #[test]
    fn plain_tail_strips_escapes_and_keeps_the_end() {
        let raw = b"\x1b[1;32mok\x1b[0m line\r\n\x1b]0;title\x0750%\r100%\nbye\x1b(B\n\n";
        assert_eq!(plain_tail(raw), "ok line\n100%\nbye");
        let many: String = (0..100).map(|i| format!("line {i}\n")).collect();
        let t = plain_tail(many.as_bytes());
        assert_eq!(t.lines().count(), 40);
        assert!(t.starts_with("line 60\n") && t.ends_with("line 99"));
        let wide = "가".repeat(3000);
        let t = plain_tail(wide.as_bytes());
        assert!(t.len() <= 4096 && t.chars().all(|c| c == '가'));
    }
}
