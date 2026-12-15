//! Attachment batches owned by the actor. No attachment bytes enter the daemon.
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::Serialize;

const MAX_FILES: usize = 16;

fn fd_path(fd: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()))
}

pub(crate) struct Batch {
    dir: File,
    seq: u64,
    names: Vec<String>,
    keep: bool,
}

impl Batch {
    pub fn stage(dir: &Path, paths: &[Box<str>]) -> io::Result<Self> {
        if paths.len() > MAX_FILES {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "at most 16 attachment files",
            ));
        }
        match fs::create_dir(dir) {
            Ok(()) => (),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(dir)?;
        let root = fd_path(&dir);
        // Include orphaned files and .tmp markers left by a crash. The actor serializes sends.
        let mut max = 0;
        for entry in fs::read_dir(&root)? {
            let name = entry?.file_name();
            if let Some(seq) = name
                .to_str()
                .and_then(|n| n.split(['-', '.']).next())
                .and_then(|n| n.parse::<u64>().ok())
            {
                max = max.max(seq);
            }
        }
        let seq = max
            .checked_add(1)
            .ok_or_else(|| io::Error::other("inbox sequence exhausted"))?;
        let mut batch = Self {
            dir,
            seq,
            names: Vec::with_capacity(paths.len()),
            keep: false,
        };
        for path in paths {
            let src = Path::new(path.as_ref());
            let raw = src
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|_| src.is_absolute())
                .ok_or_else(|| {
                    io::Error::new(
                        ErrorKind::InvalidInput,
                        "attachment paths must be absolute files",
                    )
                })?;
            // Keep the extension for consumers; never carry a separator or a control character.
            let clean: String = raw
                .trim_start_matches('.')
                .chars()
                .take(180)
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let clean = if clean.is_empty() { "file" } else { &clean };
            let mut name = format!("{seq:04}-{clean}");
            let mut suffix = 2;
            while batch.names.contains(&name) {
                name = format!("{seq:04}-{suffix}-{clean}");
                suffix += 1;
            }
            link_or_copy(src, &root.join(&name))
                .map_err(|e| io::Error::new(e.kind(), format!("{path}: {e}")))?;
            batch.names.push(name);
        }
        Ok(batch)
    }

    pub fn absolute_files(&self, dir: &Path) -> Vec<Box<str>> {
        self.names
            .iter()
            .map(|n| dir.join(n).to_string_lossy().into_owned().into_boxed_str())
            .collect()
    }

    pub fn keep(mut self) {
        self.keep = true;
    }

    /// `from`: "user", or "task <id> <role>" for a message from another worker.
    pub fn publish(self, from: &str, text: &str) -> io::Result<(u64, String)> {
        #[derive(Serialize)]
        struct Message<'a> {
            seq: u64,
            ts: u64,
            from: &'a str,
            text: &'a str,
            files: &'a [String],
        }
        let seq = self.seq;
        let message = Message {
            seq,
            ts: crate::workspace::now_ms(),
            from,
            text,
            files: &self.names,
        };
        let name = format!("{seq:04}.json");
        let dir = fd_path(&self.dir);
        let tmp = dir.join(format!("{name}.tmp"));
        let file = File::create_new(&tmp)?;
        let result = serde_json::to_writer(file, &message)
            .map_err(io::Error::from)
            .and_then(|()| fs::rename(&tmp, dir.join(&name)));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result?;
        self.keep();
        Ok((seq, name))
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        if !self.keep && !self.names.is_empty() {
            let dir = fd_path(&self.dir);
            for name in &self.names {
                let _ = fs::remove_file(dir.join(name));
            }
        }
    }
}

fn link_or_copy(src: &Path, dst: &Path) -> io::Result<()> {
    // Nonblocking so a FIFO cannot hang the actor; don't accept a symlink as an attachment.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(src)?;
    let original = file.metadata()?;
    if !original.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "attachment must be a regular file",
        ));
    }
    if fs::hard_link(src, dst).is_ok() {
        // Detect replacement between opening the source and linking the pathname.
        if dst
            .symlink_metadata()
            .is_ok_and(|m| (m.dev(), m.ino()) == (original.dev(), original.ino()))
        {
            return Ok(());
        }
        let _ = fs::remove_file(dst);
        return Err(io::Error::other("attachment changed while linking"));
    }
    copy_from(&file, dst)
}

fn copy_from(src: &File, dst: &Path) -> io::Result<()> {
    let out = File::create_new(dst)?;
    // Linux std::fs::copy uses kernel-side copying. Both paths refer to held files.
    if let Err(e) = fs::copy(fd_path(src), fd_path(&out)) {
        let _ = fs::remove_file(dst);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_shares_inode_and_fallback_copies_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join(".screen shot.png");
        fs::write(&src, b"png").unwrap();
        let inbox = dir.path().join("inbox");
        let (seq, name) = Batch::stage(&inbox, &[src.to_str().unwrap().into()])
            .unwrap()
            .publish("user", "look")
            .unwrap();
        assert_eq!((seq, name.as_str()), (1, "0001.json"));
        let linked = fs::metadata(inbox.join("0001-screen_shot.png")).unwrap();
        assert_eq!(linked.ino(), fs::metadata(&src).unwrap().ino());
        assert_eq!(linked.nlink(), 2);
        let copy = inbox.join("copy.png");
        let file = File::open(&src).unwrap();
        copy_from(&file, &copy).unwrap();
        assert_ne!(fs::metadata(&copy).unwrap().ino(), linked.ino());
        assert_eq!(fs::read(&copy).unwrap(), b"png");
        assert_eq!(
            copy_from(&file, &copy).unwrap_err().kind(),
            ErrorKind::AlreadyExists
        );
    }
}
