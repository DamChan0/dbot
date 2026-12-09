//! Session backends, enum-dispatched (no trait objects).

pub mod orca;
pub mod pty;
pub mod ring;

use std::io;
use std::path::Path;

use dbot_core::{BackendKind, SessionId};
use tokio::sync::mpsc;

use crate::config::{BackendChoice, Config};
use crate::paths::Paths;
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

pub enum Backend {
    Pty(PtyBackend),
    Orca(OrcaBackend),
}

impl Backend {
    /// `auto`: Orca if its runtime is reachable (user sees the sessions), else PTY.
    pub fn detect(cfg: &Config, paths: &Paths) -> Self {
        let use_orca = match cfg.backend {
            BackendChoice::Pty => false,
            BackendChoice::Orca => true,
            BackendChoice::Auto => orca::running(),
        };
        if use_orca {
            Backend::Orca(OrcaBackend::new(paths.state.join("sessions")))
        } else {
            Backend::Pty(PtyBackend::new(cfg.ring_bytes))
        }
    }

    pub fn kind(&self) -> BackendKind {
        match self {
            Backend::Pty(_) => BackendKind::Pty,
            Backend::Orca(_) => BackendKind::Orca,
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
        }
    }

    pub async fn send(&mut self, s: SessionId, text: &str) -> io::Result<()> {
        match self {
            Backend::Pty(b) => b.send(s, text),
            Backend::Orca(b) => b.send(s, text).await,
        }
    }

    /// Ends the worker; PTY output stays readable with `tail`.
    pub async fn stop(&mut self, s: SessionId) -> io::Result<()> {
        match self {
            Backend::Pty(b) => b.stop(s),
            Backend::Orca(b) => b.stop(s).await,
        }
    }

    /// Ends the worker and frees what the engine keeps for it. Orca tabs stay open for
    /// the user to read.
    pub fn release(&mut self, s: SessionId) -> io::Result<()> {
        match self {
            Backend::Pty(b) => b.release(s),
            Backend::Orca(_) => Ok(()),
        }
    }

    /// Backend terminal handle, persisted so a restarted engine can reach the session.
    pub fn handle(&self, s: SessionId) -> Option<Box<str>> {
        match self {
            Backend::Pty(_) => None,
            Backend::Orca(b) => b.handle(s).ok().map(Into::into),
        }
    }

    pub fn restore(&mut self, s: SessionId, handle: &str) {
        if let Backend::Orca(b) = self {
            b.restore(s, handle);
        }
    }

    /// Shows the session's terminal in its host app; only Orca has one.
    pub async fn open(&self, s: SessionId) -> io::Result<()> {
        match self {
            Backend::Pty(_) => Err(io::Error::other("not an Orca terminal")),
            Backend::Orca(b) => b.open(s).await,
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

    pub fn tail(&self, s: SessionId, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Backend::Pty(b) => b.tail(s, out),
            Backend::Orca(_) => Err(io::Error::other(
                "the session runs in an Orca tab; read its output there",
            )),
        }
    }
}
