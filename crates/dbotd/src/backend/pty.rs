//! Workers in PTYs owned by the engine (fallback when Orca is not running).

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use dbot_core::SessionId;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::mpsc;

use super::ring::Ring;
use super::{BackendMsg, Probe, SpawnSpec};

/// How long a stopped worker gets to exit on SIGTERM before its group is SIGKILLed.
const KILL_GRACE: Duration = Duration::from_secs(3);

struct Live {
    writer: Box<dyn Write + Send>,
    _master: Box<dyn MasterPty + Send>,
    /// Leader of the worker's process group (portable-pty `setsid`s the child).
    pid: i32,
}

struct PtySession {
    /// `None` once the worker exited or was stopped; the output ring stays for `tail`.
    live: Option<Live>,
    ring: Ring,
    /// When bytes last went into the ring (spawn time before the first output).
    last_output: Instant,
}

pub struct PtyBackend {
    ring_bytes: usize,
    /// Indexed by `SessionId`.
    sessions: Vec<Option<PtySession>>,
}

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// Signals the whole process group, so children of the worker (shells, test runners,
/// background jobs) go too. Processes that `setsid` themselves away are out of reach.
pub fn kill_group(pid: i32, sig: i32) -> io::Result<()> {
    // SAFETY: plain syscall on a pid we spawned; no memory is shared.
    if unsafe { libc::killpg(pid, sig) } == 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    // The group is already gone.
    if e.raw_os_error() == Some(libc::ESRCH) {
        Ok(())
    } else {
        Err(e)
    }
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
        let pid = child
            .process_id()
            .and_then(|p| i32::try_from(p).ok())
            .ok_or_else(|| other("worker has no pid"))?;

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
            let how: Box<str> = match child.wait() {
                Ok(st) => match st.signal() {
                    Some(sig) => format!("was killed by signal ({sig})").into(),
                    None => format!("exited with code {}", st.exit_code()).into(),
                },
                Err(e) => format!("ended ({e})").into(),
            };
            let _ = tx.blocking_send(BackendMsg::Exited(s, how));
        });

        let i = s.0 as usize;
        if self.sessions.len() <= i {
            self.sessions.resize_with(i + 1, || None);
        }
        self.sessions[i] = Some(PtySession {
            live: Some(Live {
                writer,
                _master: pair.master,
                pid,
            }),
            ring: Ring::new(self.ring_bytes),
            last_output: Instant::now(),
        });
        Ok(())
    }

    /// Types `text` + Enter into a live session.
    pub fn send(&mut self, s: SessionId, text: &str) -> io::Result<()> {
        let live = self
            .get(s)
            .and_then(|x| x.live.as_mut())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "session not running"))?;
        live.writer.write_all(text.as_bytes())?;
        live.writer.write_all(b"\r")?;
        live.writer.flush()
    }

    /// SIGTERM to the worker's process group, SIGKILL after a grace period. Closes the
    /// PTY; the output ring stays for `tail`.
    pub fn stop(&mut self, s: SessionId) -> io::Result<()> {
        let Some(live) = self.get(s).and_then(|x| x.live.take()) else {
            return Ok(());
        };
        let pid = live.pid;
        kill_group(pid, libc::SIGTERM)?;
        tokio::spawn(async move {
            tokio::time::sleep(KILL_GRACE).await;
            // ponytail: the pgid could be reused within the grace period; pid reuse that
            // fast needs pid exhaustion. Track the reaped child if that ever matters.
            let _ = kill_group(pid, libc::SIGKILL);
        });
        Ok(())
    }

    /// Stops the session and frees its ring.
    pub fn release(&mut self, s: SessionId) -> io::Result<()> {
        let r = self.stop(s);
        if let Some(x) = self.sessions.get_mut(s.0 as usize) {
            *x = None;
        }
        r
    }

    pub fn output(&mut self, s: SessionId, bytes: &[u8]) {
        if let Some(sess) = self.get(s) {
            sess.ring.push(bytes);
            sess.last_output = Instant::now();
        }
    }

    /// The worker is gone: close the PTY, keep the ring.
    pub fn exited(&mut self, s: SessionId) {
        if let Some(sess) = self.get(s) {
            sess.live = None;
        }
    }

    pub fn tail(&self, s: SessionId, out: &mut Vec<u8>) -> io::Result<()> {
        let sess = self
            .sessions
            .get(s.0 as usize)
            .and_then(Option::as_ref)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such session"))?;
        sess.ring.copy_to(out);
        Ok(())
    }

    /// Alive while the PTY is open and the worker process has not exited. Output-less
    /// children holding the PTY open would hide a dead worker from the reader thread.
    pub fn probe(&self, s: SessionId) -> Probe {
        let Some(sess) = self.sessions.get(s.0 as usize).and_then(Option::as_ref) else {
            return Probe::DEAD;
        };
        Probe {
            alive: Some(sess.live.as_ref().is_some_and(|l| !has_exited(l.pid))),
            last_output: Some(sess.last_output),
        }
    }
}

/// `try_wait` without reaping (`WNOWAIT`): the reader thread still collects the status.
fn has_exited(pid: i32) -> bool {
    // SAFETY: zeroed siginfo_t is a valid out-parameter; plain syscall on our own child.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let r = unsafe {
        libc::waitid(
            libc::P_PID,
            pid as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    // An error means it is no longer our child to wait for: already reaped.
    // SAFETY: waitid filled `info` (si_pid stays 0 while the child runs).
    r != 0 || unsafe { info.si_pid() } != 0
}
