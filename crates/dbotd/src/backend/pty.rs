//! Workers in PTYs owned by the engine (fallback when Orca is not running).

use std::io::{self, Read, Write};

use dbot_core::SessionId;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::mpsc;

use super::ring::Ring;
use super::{BackendMsg, SpawnSpec};

struct PtySession {
    writer: Box<dyn Write + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    _master: Box<dyn MasterPty + Send>,
    ring: Ring,
    alive: bool,
}

pub struct PtyBackend {
    ring_bytes: usize,
    /// Indexed by `SessionId`.
    sessions: Vec<Option<PtySession>>,
}

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

impl PtyBackend {
    pub fn new(ring_bytes: usize) -> Self {
        PtyBackend {
            ring_bytes,
            sessions: Vec::new(),
        }
    }

    fn get(&mut self, s: SessionId) -> Option<&mut PtySession> {
        self.sessions.get_mut(s.0 as usize)?.as_mut()
    }

    pub fn spawn(
        &mut self,
        s: SessionId,
        spec: &SpawnSpec<'_>,
        tx: mpsc::Sender<BackendMsg>,
    ) -> io::Result<()> {
        let (prog, args) = spec
            .cmd
            .split_first()
            .ok_or_else(|| other("empty agent command"))?;
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 40,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(other)?;
        let mut cmd = CommandBuilder::new(&**prog);
        for a in args {
            cmd.arg(&**a);
        }
        cmd.arg(spec.prompt);
        cmd.cwd(spec.cwd);
        for (k, v) in spec.env {
            cmd.env(k, v);
        }
        let mut child = pair.slave.spawn_command(cmd).map_err(other)?;
        // Only the child keeps the slave open, so the reader sees EOF when it exits.
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(other)?;
        let writer = pair.master.take_writer().map_err(other)?;
        let killer = child.clone_killer();

        tokio::task::spawn_blocking(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx
                            .blocking_send(BackendMsg::Output(s, buf[..n].into()))
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
            let code = child
                .wait()
                .ok()
                .filter(|st| st.signal().is_none())
                .map(|st| st.exit_code() as i32);
            let _ = tx.blocking_send(BackendMsg::Exited(s, code));
        });

        let i = s.0 as usize;
        if self.sessions.len() <= i {
            self.sessions.resize_with(i + 1, || None);
        }
        self.sessions[i] = Some(PtySession {
            writer,
            killer,
            _master: pair.master,
            ring: Ring::new(self.ring_bytes),
            alive: true,
        });
        Ok(())
    }

    /// Types `text` + Enter into a live session.
    pub fn send(&mut self, s: SessionId, text: &str) -> io::Result<()> {
        let sess = self
            .get(s)
            .filter(|x| x.alive)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "session not running"))?;
        sess.writer.write_all(text.as_bytes())?;
        sess.writer.write_all(b"\r")?;
        sess.writer.flush()
    }

    /// Kills the worker and frees the session (and its ring).
    pub fn stop(&mut self, s: SessionId) -> io::Result<()> {
        let Some(mut sess) = self.sessions.get_mut(s.0 as usize).and_then(Option::take) else {
            return Ok(());
        };
        // The child may have exited before its Exited message was handled (ESRCH = 3).
        if sess.alive
            && let Err(e) = sess.killer.kill()
            && e.raw_os_error() != Some(3)
        {
            return Err(e);
        }
        Ok(())
    }

    pub fn output(&mut self, s: SessionId, bytes: &[u8]) {
        if let Some(sess) = self.get(s) {
            sess.ring.push(bytes);
        }
    }

    pub fn exited(&mut self, s: SessionId) {
        if let Some(sess) = self.get(s) {
            sess.alive = false;
        }
    }

    pub fn tail(&self, s: SessionId, out: &mut Vec<u8>) {
        if let Some(Some(sess)) = self.sessions.get(s.0 as usize) {
            sess.ring.copy_to(out);
        }
    }
}
