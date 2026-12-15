use std::io;
use std::os::unix::{net::UnixStream, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct Runtime(Arc<Mutex<Option<Child>>>);

impl Runtime {
    pub fn ensure(&self, socket: &Path) -> Result<(), String> {
        let mut child = self.lock()?;
        Self::reap(&mut child)?;
        if child.is_none() && UnixStream::connect(socket).is_err() {
            *child = Some(spawn().map_err(|err| err.to_string())?);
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

fn spawn() -> io::Result<Child> {
    dbot_command()?
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
}
