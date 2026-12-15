use std::io;
use std::os::unix::{net::UnixStream, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct Runtime(Arc<Mutex<Option<Child>>>);

impl Runtime {
    pub fn fake_setting(path: &Path) -> bool {
        std::fs::read(path).is_ok_and(|bytes| bytes == b"1\n")
    }

    pub fn set_fake(&self, setting: &Path, socket: &Path, fake: bool) -> Result<(), String> {
        let mut child = self.lock()?;
        Self::reap(&mut child)?;
        if child.is_none() && UnixStream::connect(socket).is_ok() {
            return Err("systemd 또는 외부 터미널의 엔진은 앱에서 바꿀 수 없어요.".into());
        }
        let parent = setting.parent().ok_or("설정 경로가 올바르지 않습니다")?;
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        std::fs::write(setting, if fake { b"1\n" } else { b"0\n" })
            .map_err(|err| err.to_string())?;
        if let Some(old) = child.as_mut() {
            // SIGTERM lets dbotd stop workers and unlink its own socket.
            let result = Command::new("kill")
                .args(["-TERM", &old.id().to_string()])
                .status()
                .map_err(|err| err.to_string())?;
            if !result.success() {
                return Err("앱 엔진을 중지할 수 없습니다".into());
            }
            old.wait().map_err(|err| err.to_string())?;
        }
        *child = Some(spawn(fake).map_err(|err| err.to_string())?);
        Ok(())
    }

    pub fn ensure(&self, socket: &Path, fake: bool) -> Result<(), String> {
        let mut child = self.lock()?;
        Self::reap(&mut child)?;
        if child.is_none() && UnixStream::connect(socket).is_err() {
            *child = Some(spawn(fake).map_err(|err| err.to_string())?);
        }
        Ok(())
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Option<Child>>, String> {
        self.0.lock().map_err(|err| err.to_string())
    }

    fn reap(child: &mut Option<Child>) -> Result<(), String> {
        if let Some(process) = child
            && process.try_wait().map_err(|err| err.to_string())?.is_some()
        {
            *child = None;
        }
        Ok(())
    }
}

pub fn dbot_command() -> io::Result<Command> {
    let adjacent = std::env::current_exe()?.with_file_name("dbot");
    let installed = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|p| p.join(".local/bin/dbot"));
    let dbot = std::iter::once(adjacent)
        .chain(installed)
        .find(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("dbot"));
    Ok(Command::new(dbot))
}

fn spawn(fake: bool) -> io::Result<Child> {
    let mut cmd = dbot_command()?;
    cmd.arg("daemon");
    if fake {
        cmd.arg("--fake");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
}
