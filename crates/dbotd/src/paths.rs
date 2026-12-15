use std::env;
use std::path::{Path, PathBuf};

use dbot_core::{MissionId, TaskId, WsId};

#[derive(Clone, Debug)]
pub struct Paths {
    /// The user's home: where the harnesses keep their MCP servers and skills.
    pub home: PathBuf,
    /// `$XDG_STATE_HOME/dbot`: missions, event logs, task dirs.
    pub state: PathBuf,
    /// `$XDG_RUNTIME_DIR/dbot.sock`.
    pub socket: PathBuf,
    /// `$XDG_CONFIG_HOME/dbot/config.toml`.
    pub config: PathBuf,
    /// `$XDG_DATA_HOME/dbot`: git worktrees made for workspaces.
    pub data: PathBuf,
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
        let data = xdg("XDG_DATA_HOME", &home, ".local/share").join("dbot");
        Paths {
            home,
            state,
            socket,
            config,
            data,
        }
    }

    /// Everything under one root (tests, sandboxes).
    pub fn under(root: &Path) -> Self {
        Paths {
            home: root.join("home"),
            state: root.join("state"),
            socket: root.join("dbot.sock"),
            config: root.join("config.toml"),
            data: root.join("data"),
        }
    }

    pub fn workspaces(&self) -> PathBuf {
        self.state.join("workspaces")
    }

    pub fn ws_dir(&self, w: WsId) -> PathBuf {
        self.workspaces().join(w.to_string())
    }

    pub fn worktrees(&self) -> PathBuf {
        self.data.join("worktrees")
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
