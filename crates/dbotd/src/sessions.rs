//! Agent sessions that are in dbot mode, registered by `dbot session attach`.
//!
//! Memory only. Nothing polls: the extension heartbeats from its per-turn hook (and re-attaches
//! after an engine restart), and entries expire lazily, when the list is read or written.
use serde::Serialize;

/// A session not seen for this long is dropped even if its process is still alive.
pub const TTL_MS: u64 = 3 * 60 * 60 * 1000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Session {
    pub harness: Box<str>,
    pub id: Box<str>,
    pub cwd: Box<str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<Box<str>>,
    /// The session's process: once it is gone the session is dropped.
    #[serde(skip)]
    pub pid: Option<u32>,
    /// First attach, unix ms.
    pub since: u64,
    /// Last attach, unix ms.
    pub seen: u64,
}

#[derive(Default)]
pub struct Sessions(Vec<Session>);

pub fn pid_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 only checks that the process exists.
    (unsafe { libc::kill(pid, 0) } == 0)
        || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn valid_harness(s: &str) -> bool {
    s.len() <= 16
        && s.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// Session ids are file names in the agent's state and shell words in `DBOT_ORIGIN_SESSION`.
pub fn valid_id(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

impl Sessions {
    /// Registers or refreshes a session. Returns whether anything a viewer sees changed
    /// (a plain heartbeat does not).
    pub fn attach(
        &mut self,
        mut new: Session,
        now: u64,
        alive: impl Fn(u32) -> bool,
    ) -> Result<bool, String> {
        if !valid_harness(&new.harness) {
            return Err(format!("bad harness {:?}", new.harness));
        }
        if !valid_id(&new.id) {
            return Err(format!("bad session id {:?}", new.id));
        }
        if !new.cwd.starts_with('/') || new.cwd.len() > 4096 {
            return Err(format!("session cwd {:?} is not an absolute path", new.cwd));
        }
        new.title = new
            .title
            .as_deref()
            .and_then(|t| t.lines().map(str::trim).find(|l| !l.is_empty()))
            .map(|t| t.chars().take(120).collect::<String>().into());
        let mut changed = self.prune(now, alive);
        new.seen = now;
        match self.0.iter_mut().find(|s| s.id == new.id) {
            Some(old) => {
                new.since = old.since;
                changed |= old.harness != new.harness
                    || old.cwd != new.cwd
                    || old.title != new.title
                    || old.pid != new.pid;
                *old = new;
            }
            None => {
                new.since = now;
                self.0.push(new);
                changed = true;
            }
        }
        Ok(changed)
    }

    pub fn detach(&mut self, id: &str) -> bool {
        let before = self.0.len();
        self.0.retain(|s| &*s.id != id);
        self.0.len() != before
    }

    /// Drops sessions whose process is gone or that were not seen for [`TTL_MS`].
    pub fn prune(&mut self, now: u64, alive: impl Fn(u32) -> bool) -> bool {
        let before = self.0.len();
        self.0.retain(|s| Self::live(s, now, &alive));
        self.0.len() != before
    }

    fn live(s: &Session, now: u64, alive: &impl Fn(u32) -> bool) -> bool {
        now.saturating_sub(s.seen) < TTL_MS && s.pid.is_none_or(alive)
    }

    /// The sessions still alive, without changing the list.
    pub fn active<'a>(
        &'a self,
        now: u64,
        alive: impl Fn(u32) -> bool + 'a,
    ) -> impl Iterator<Item = &'a Session> {
        self.0.iter().filter(move |s| Self::live(s, now, &alive))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, pid: Option<u32>) -> Session {
        Session {
            harness: "omp".into(),
            id: id.into(),
            cwd: "/tmp".into(),
            title: None,
            pid,
            since: 0,
            seen: 0,
        }
    }

    #[test]
    fn attach_is_idempotent_and_detach_removes() {
        let mut s = Sessions::default();
        assert!(s.attach(session("a", None), 100, |_| true).unwrap());
        assert!(!s.attach(session("a", None), 200, |_| true).unwrap());
        let seen: Vec<_> = s.active(300, |_| true).collect();
        assert_eq!((seen[0].since, seen[0].seen), (100, 200));
        assert!(s.attach(session("a", Some(7)), 300, |_| true).unwrap());
        assert!(s.detach("a"));
        assert!(!s.detach("a"));
        assert_eq!(s.active(300, |_| true).count(), 0);
    }

    #[test]
    fn sessions_expire_by_heartbeat_and_by_process() {
        let mut s = Sessions::default();
        s.attach(session("old", None), 0, |_| true).unwrap();
        s.attach(session("gone", Some(1)), 0, |_| true).unwrap();
        s.attach(session("kept", Some(2)), 0, |_| true).unwrap();
        let alive = |pid| pid != 1;
        let now = TTL_MS - 1;
        let ids = |s: &Sessions, now| -> Vec<String> {
            s.active(now, alive).map(|s| s.id.to_string()).collect()
        };
        assert_eq!(ids(&s, now), ["old", "kept"]);
        assert_eq!(ids(&s, TTL_MS), Vec::<String>::new());
        // Reading never mutates; a write drops the dead ones.
        assert!(s.prune(now, alive));
        assert!(!s.prune(now, alive));
        assert!(s.attach(session("new", None), TTL_MS, alive).unwrap());
        assert_eq!(ids(&s, TTL_MS), ["new"]);
    }

    #[test]
    fn bad_identity_is_refused() {
        let mut s = Sessions::default();
        for bad in ["", "a b", "a/b", "'; rm"] {
            assert!(s.attach(session(bad, None), 0, |_| true).is_err(), "{bad}");
        }
        let mut relative = session("a", None);
        relative.cwd = "tmp".into();
        assert!(s.attach(relative, 0, |_| true).is_err());
        let mut upper = session("a", None);
        upper.harness = "OMP".into();
        assert!(s.attach(upper, 0, |_| true).is_err());
    }
}
