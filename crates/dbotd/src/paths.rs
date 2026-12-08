use std::env;
use std::path::{Path, PathBuf};

use dbot_core::{MissionId, TaskId};

#[derive(Clone, Debug)]
pub struct Paths {
    /// `$XDG_STATE_HOME/dbot`: missions, event logs, task dirs.
    pub state: PathBuf,
    /// `$XDG_RUNTIME_DIR/dbot.sock`.
    pub socket: PathBuf,
    /// `$XDG_CONFIG_HOME/dbot/config.toml`.
    pub config: PathBuf,
}

fn xdg(var: &str, home: &Path, fallback: &str) -> PathBuf {
    match env::var_os(var).map(PathBuf::from) {
        Some(p) if p.is_absolute() => p,
        _ => home.join(fallback),
    }
}

impl Paths {
    pub fn from_env() -> Self {
        let home = PathBuf::from(env::var_os("HOME").unwrap_or_else(|| "/tmp".into()));
        let state = xdg("XDG_STATE_HOME", &home, ".local/state").join("dbot");
        let socket = match env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
            Some(p) if p.is_absolute() => p.join("dbot.sock"),
            _ => state.join("dbot.sock"),
        };
        let config = xdg("XDG_CONFIG_HOME", &home, ".config").join("dbot/config.toml");
        Paths {
            state,
            socket,
            config,
        }
    }

    /// Everything under one root (tests, sandboxes).
    pub fn under(root: &Path) -> Self {
        Paths {
            state: root.join("state"),
            socket: root.join("dbot.sock"),
            config: root.join("config.toml"),
        }
    }

    pub fn missions(&self) -> PathBuf {
        self.state.join("missions")
    }

    pub fn mission_dir(&self, m: MissionId) -> PathBuf {
        self.missions().join(m.0.to_string())
    }

    pub fn task_dir(&self, m: MissionId, t: TaskId) -> PathBuf {
        self.mission_dir(m).join("tasks").join(t.0.to_string())
    }
}
