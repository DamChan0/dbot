use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Subcommand};
use serde_json::{Value, json};

mod herdr;

const FILES: &[(&str, &str)] = &[
    ("SKILL.md", include_str!("../../../skill/SKILL.md")),
    (
        "references/cli-reference.md",
        include_str!("../../../skill/references/cli-reference.md"),
    ),
    (
        "references/result-contract.md",
        include_str!("../../../skill/references/result-contract.md"),
    ),
];
// Codex uses the first target too; installing into ~/.codex/skills is unnecessary.
const TARGETS: [(&str, &str); 2] = [("agents", ".agents"), ("claude", ".claude")];

#[derive(Args)]
pub struct Skill {
    /// Print machine-readable installation status.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    action: Action,
}

#[derive(Clone, Copy, Subcommand)]
enum Action {
    /// Show the installed skill version, agent links, and Herdr integrations.
    Status,
    /// Install or update the bundled skill, agent links, and Herdr integrations.
    Install {
        /// Replace conflicting entries, moving them to backups first.
        #[arg(long)]
        force: bool,
    },
    /// Remove the managed skill and integrations and only their owned links.
    Uninstall,
}

impl Skill {
    pub fn run(self, data: &Path) -> ExitCode {
        // SAFETY: geteuid has no arguments or memory preconditions.
        self.run_as(data, unsafe { libc::geteuid() })
    }

    fn run_as(self, data: &Path, euid: libc::uid_t) -> ExitCode {
        if euid == 0 && !matches!(self.action, Action::Status) {
            return crate::fail(
                "skill: run without sudo as your regular user. The AppImage and chmod +x need no sudo.",
            );
        }
        let Some(home) = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        else {
            return crate::fail("skill: HOME must be an absolute path");
        };
        let location = data.join("skill");
        let targets = TARGETS.map(|(id, dir)| Target {
            id,
            path: home.join(dir).join("skills/dbot"),
            backup: None,
        });
        let mut bundle = Bundle {
            version: version(FILES),
            location,
            targets,
        };
        let report = (|| {
            // Serialize writes across the skill, the integration bundle, and their links.
            if matches!(self.action, Action::Install { .. }) {
                fs::create_dir_all(data)?;
            }
            let lock = if matches!(self.action, Action::Status) {
                None
            } else {
                optional(File::open(data))?
            };
            if let Some(lock) = &lock {
                lock.lock()?;
            }
            bundle.apply(data, self.action)?;
            let mut report = bundle.status()?;
            let (integrations, update) = herdr::Herdr::new(data, &home).apply(self.action)?;
            report["integrations"] = integrations;
            report["integrations_update"] = json!(update);
            Ok::<_, io::Error>(report)
        })();
        match report {
            Ok(report) if self.json => println!("{report}"),
            Ok(report) => {
                println!(
                    "{}: {}",
                    bundle.location.display(),
                    report["payload"].as_str().unwrap_or_default()
                );
                for row in ["targets", "integrations"]
                    .iter()
                    .flat_map(|key| report[key].as_array().into_iter().flatten())
                {
                    let path = row["path"].as_str().unwrap_or_default();
                    let status = row["status"].as_str().unwrap_or_default();
                    if let Some(reason) = row["reason"].as_str() {
                        println!("{path}: {status} ({reason})");
                    } else {
                        println!("{path}: {status}");
                    }
                    if let Some(backup) = row["backup"].as_str() {
                        println!("  backup: {backup}");
                    }
                }
            }
            Err(err) => return crate::fail(format_args!("skill: {err}")),
        }
        ExitCode::SUCCESS
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Missing,
    Installed,
    Outdated,
    Conflict,
    Skipped,
}

impl Status {
    fn name(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Installed => "installed",
            Self::Outdated => "outdated",
            Self::Conflict => "conflict",
            Self::Skipped => "skipped",
        }
    }
}

struct Bundle {
    version: String,
    location: PathBuf,
    targets: [Target; 2],
}

impl Bundle {
    fn apply(&mut self, data: &Path, action: Action) -> io::Result<()> {
        if matches!(action, Action::Status) {
            return Ok(());
        }
        let (payload, _) = self.payload()?;
        if payload == Status::Conflict {
            return Ok(());
        }
        match action {
            Action::Status => unreachable!(),
            Action::Install { force } => {
                if payload != Status::Installed {
                    self.install_payload(data, payload == Status::Outdated)?;
                }
                for target in &mut self.targets {
                    target.install(&self.location, force)?;
                }
            }
            Action::Uninstall => {
                for target in &self.targets {
                    if target.points_to(&self.location)? == Some(true) {
                        fs::remove_file(&target.path)?;
                    }
                }
                if payload != Status::Missing {
                    remove_tree(&self.location)?;
                }
            }
        }
        Ok(())
    }

    fn install_payload(&self, data: &Path, replace: bool) -> io::Result<()> {
        debug_assert_eq!(self.location.parent(), Some(data));
        install_tree(&self.location, &self.version, FILES, replace, |_| Ok(()))
    }

    fn payload(&self) -> io::Result<(Status, Option<String>)> {
        payload(&self.location, &self.version, FILES)
    }
}

fn install_tree(
    path: &Path,
    tag: &str,
    files: &[(&str, &str)],
    replace: bool,
    extras: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let parent = path.parent().expect("bundle inside dbot data");
    let stage = tempfile::tempdir_in(parent)?;
    let staged = stage.path().join("bundle");
    for (name, text) in files {
        let file = staged.join(name);
        fs::create_dir_all(file.parent().expect("file inside bundle"))?;
        fs::write(file, text)?;
    }
    fs::write(staged.join("VERSION"), tag)?;
    extras(&staged)?;
    let flags = if replace {
        libc::RENAME_EXCHANGE
    } else {
        libc::RENAME_NOREPLACE
    };
    rename(&staged, path, flags)?;
    stage.close()
}

fn remove_tree(path: &Path) -> io::Result<()> {
    let stage = tempfile::tempdir_in(path.parent().expect("bundle inside dbot data"))?;
    fs::rename(path, stage.path().join("old"))?;
    stage.close()
}

fn payload(
    location: &Path,
    tag: &str,
    files: &[(&str, &str)],
) -> io::Result<(Status, Option<String>)> {
    let Some(meta) = optional(fs::symlink_metadata(location))? else {
        return Ok((Status::Missing, None));
    };
    if !meta.is_dir() {
        return Ok((Status::Conflict, None));
    }
    let Some(version) = read_version(&location.join("VERSION"))? else {
        return Ok((Status::Conflict, None));
    };
    let current = version == tag
        && files.iter().all(|(path, text)| {
            let file = location.join(path);
            fs::symlink_metadata(&file).is_ok_and(|m| m.is_file() && m.len() == text.len() as u64)
                && fs::read(file).is_ok_and(|bytes| bytes == text.as_bytes())
        });
    Ok((
        if current {
            Status::Installed
        } else {
            Status::Outdated
        },
        Some(version),
    ))
}

impl Bundle {
    fn status(&self) -> io::Result<Value> {
        let (payload, installed_version) = self.payload()?;
        let targets = self
            .targets
            .iter()
            .zip(TARGETS)
            .map(|(target, (_, dir))| {
                let available = target.parent().is_dir();
                let status = if available {
                    match target.points_to(&self.location)? {
                        Some(true) => payload,
                        Some(false) => Status::Conflict,
                        None => Status::Missing,
                    }
                } else {
                    Status::Skipped
                };
                Ok(json!({
                    "id": target.id,
                    "path": target.path.to_string_lossy(),
                    "status": status.name(),
                    "available": available,
                    "reason": (!available).then(|| format!("~/{dir} not found")),
                    "backup": target.backup.as_ref().map(|p| p.to_string_lossy()),
                }))
            })
            .collect::<io::Result<Vec<_>>>()?;
        Ok(json!({
            "location": self.location.to_string_lossy(),
            "version": self.version.trim_end(),
            "installed_version": installed_version.as_deref().map(str::trim_end),
            "payload": payload.name(),
            "targets": targets,
        }))
    }
}

struct Target {
    id: &'static str,
    path: PathBuf,
    backup: Option<PathBuf>,
}

impl Target {
    fn parent(&self) -> &Path {
        self.path
            .parent()
            .expect("target always has a skills directory")
    }

    fn points_to(&self, location: &Path) -> io::Result<Option<bool>> {
        if !self.parent().is_dir() {
            return Ok(None);
        }
        let Some(meta) = optional(fs::symlink_metadata(&self.path))? else {
            return Ok(None);
        };
        if !meta.is_symlink() {
            return Ok(Some(false));
        }
        let dest = self.parent().join(fs::read_link(&self.path)?);
        Ok(Some(
            dest == location
                || dest.canonicalize().is_ok_and(|dest| {
                    location
                        .canonicalize()
                        .is_ok_and(|location| location == dest)
                }),
        ))
    }

    fn install(&mut self, location: &Path, force: bool) -> io::Result<bool> {
        if !self.parent().is_dir() {
            return Ok(false);
        }
        match self.points_to(location)? {
            None => symlink(location, &self.path).map(|()| true),
            Some(false) if force => {
                // Keep the previous entry outside the agent's skill search tree.
                let agent_home = self.parent().parent().expect("skills inside agent home");
                let stage = tempfile::Builder::new()
                    .prefix("dbot-skill-backup-")
                    .tempdir_in(agent_home)?;
                let previous = stage.path().join("dbot");
                symlink(location, &previous)?;
                rename(&previous, &self.path, libc::RENAME_EXCHANGE)?;
                self.backup = Some(stage.keep().join("dbot"));
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn read_version(path: &Path) -> io::Result<Option<String>> {
    if !optional(fs::symlink_metadata(path))?.is_some_and(|meta| meta.is_file()) {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(128).read_to_end(&mut bytes)?;
    Ok(String::from_utf8(bytes).ok().filter(|s| {
        s.strip_suffix('\n')
            .and_then(|s| s.split_once('+'))
            .is_some_and(|(version, hash)| {
                !version.is_empty()
                    && hash.len() == 16
                    && hash.bytes().all(|b| b.is_ascii_hexdigit())
            })
    }))
}

fn rename(from: &Path, to: &Path, flags: libc::c_uint) -> io::Result<()> {
    let from = CString::new(from.as_os_str().as_encoded_bytes())?;
    let to = CString::new(to.as_os_str().as_encoded_bytes())?;
    // SAFETY: both path arguments are NUL-terminated C strings alive for the call.
    if unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            flags,
        )
    } == 0
    {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn version(files: &[(&str, &str)]) -> String {
    // Stable FNV-1a over file names and contents (Markdown may contain newlines).
    let hash = files
        .iter()
        .flat_map(|(path, text)| path.bytes().chain([0]).chain(text.bytes()).chain([0]))
        .fold(0xcbf29ce484222325u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
    format!("{}+{hash:016x}\n", env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_cannot_install_or_uninstall_the_skill() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("dbot");
        for action in [Action::Install { force: true }, Action::Uninstall] {
            assert_ne!(
                Skill {
                    json: false,
                    action
                }
                .run_as(&data, 0),
                ExitCode::SUCCESS
            );
            assert!(
                !data.exists(),
                "root skill command created the data directory"
            );
        }
    }

    #[test]
    fn foreign_payload_is_never_replaced_and_a_previous_version_is_outdated() {
        let root = tempfile::tempdir().unwrap();
        let mut bundle = Bundle {
            version: version(FILES),
            location: root.path().join("skill"),
            targets: TARGETS.map(|(id, dir)| Target {
                id,
                path: root.path().join(dir).join("skills/dbot"),
                backup: None,
            }),
        };
        fs::create_dir(&bundle.location).unwrap();
        let user_file = bundle.location.join("user.md");
        fs::write(&user_file, "foreign").unwrap();
        assert!(bundle.payload().unwrap().0 == Status::Conflict);
        bundle
            .apply(root.path(), Action::Install { force: true })
            .unwrap();
        bundle.apply(root.path(), Action::Uninstall).unwrap();
        assert_eq!(bundle.status().unwrap()["payload"], "conflict");
        assert_eq!(fs::read_to_string(user_file).unwrap(), "foreign");

        fs::write(bundle.location.join("VERSION"), "0.0.1+0000000000000000\n").unwrap();
        assert!(bundle.payload().unwrap().0 == Status::Outdated);
    }
}
