use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use dbotd::paths::Paths;

pub fn daemon_command(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dbotd"));
    cmd.env("HOME", root)
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_RUNTIME_DIR", root.join("run"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env_remove("DBOT_FAKE")
        .env_remove("DBOT_FAKE_LEAD");
    // A test run inside a Dbot worker must not inherit that worker's identity.
    for (key, _) in std::env::vars_os().filter(|(k, _)| k.to_string_lossy().starts_with("DBOT_")) {
        cmd.env_remove(key);
    }
    cmd
}

pub struct Daemon(Child);

impl Daemon {
    pub fn start(root: &Path, cmd: &mut Command) -> (Self, Paths) {
        std::fs::create_dir_all(root.join("run")).unwrap();
        let daemon = Self(cmd.stderr(Stdio::inherit()).spawn().unwrap());
        let paths = Paths {
            home: root.to_path_buf(),
            state: root.join("state/dbot"),
            socket: root.join("run/dbot.sock"),
            config: root.join("config/dbot/config.toml"),
            data: root.join("data/dbot"),
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while UnixStream::connect(&paths.socket).is_err() {
            assert!(Instant::now() < deadline, "daemon did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        (daemon, paths)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
