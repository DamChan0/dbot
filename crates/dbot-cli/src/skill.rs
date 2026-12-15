use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, IsTerminal, Read, Write};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Subcommand};
use serde_json::{Value, json};

mod agents;
mod allowlist;
mod herdr;
mod picker;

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

#[derive(Args)]
pub struct Skill {
    /// Print machine-readable installation status.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show the installed skill version, agent skills and commands, and Herdr integrations.
    Status,
    /// Install or update the bundled skill, agent skills and commands, and Herdr integrations.
    Install(InstallOpts),
    /// Remove the bundled skill and its managed agent and Herdr entries.
    Uninstall,
}

#[derive(Args, Default)]
struct InstallOpts {
    /// Replace conflicting entries, moving them to backups first.
    #[arg(long)]
    force: bool,
    /// Install all defaults without asking (agents and CI: always pass this).
    #[arg(short, long)]
    yes: bool,
    /// Install only these: claude, omp, codex, pi, gemini, cursor, agents, herdr.
    #[arg(long, value_delimiter = ',', value_name = "LIST")]
    only: Vec<String>,
    /// Install everything except these (same names as --only).
    #[arg(long, value_delimiter = ',', value_name = "LIST")]
    skip: Vec<String>,
    /// Do not add dbot to OMP's skills.includeSkills.
    #[arg(long)]
    no_omp_allowlist: bool,
}

#[derive(Clone, Copy)]
enum Action {
    Status,
    Install { force: bool },
    Uninstall,
}

/// What an install touches. The default (nothing off) is every detected target.
#[derive(Default)]
struct Selection {
    /// Ids left out: harness ids from `agents::discover` and `herdr`.
    off: Vec<String>,
    allowlist: bool,
    /// Written to `config.toml` as `impl_agent` when it is absent.
    agent: Option<String>,
}

impl Selection {
    fn on(&self, id: &str) -> bool {
        !self.off.iter().any(|o| o == id)
    }

    fn from_opts(opts: &InstallOpts) -> io::Result<Self> {
        let known =
            |name: &String| picker::HARNESSES.iter().any(|(id, _)| id == name) || name == "herdr";
        if let Some(bad) = opts.only.iter().chain(&opts.skip).find(|n| !known(n)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "unknown name {bad:?} (use claude, omp, codex, pi, gemini, cursor, agents, herdr)"
                ),
            ));
        }
        let off: Vec<String> = picker::HARNESSES
            .iter()
            .map(|(id, _)| *id)
            .chain(["herdr"])
            .filter(|id| {
                opts.skip.iter().any(|s| s == id)
                    || (!opts.only.is_empty() && !opts.only.iter().any(|o| o == id))
            })
            .map(str::to_owned)
            .collect();
        let omp = !off.iter().any(|o| o == "omp");
        Ok(Self {
            off,
            allowlist: omp && !opts.no_omp_allowlist,
            agent: None,
        })
    }
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(name).is_file()))
}

impl Skill {
    pub fn run(self, data: &Path, config: &Path) -> ExitCode {
        // SAFETY: geteuid has no arguments or memory preconditions.
        self.run_as(data, config, unsafe { libc::geteuid() })
    }

    fn run_as(self, data: &Path, config: &Path, euid: libc::uid_t) -> ExitCode {
        let (action, opts) = match self.command {
            Command::Status => (Action::Status, InstallOpts::default()),
            Command::Install(opts) => (Action::Install { force: opts.force }, opts),
            Command::Uninstall => (Action::Uninstall, InstallOpts::default()),
        };
        if euid == 0 && !matches!(action, Action::Status) {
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
        let prompt = agents::prompt(&location);
        let targets = match agents::discover(&home) {
            Ok(targets) => targets,
            Err(err) => return crate::fail(format_args!("skill: {err}")),
        };
        let mut bundle = Bundle {
            version: version(FILES),
            location,
            targets,
        };
        let mut herdr = herdr::Herdr::new(data, &home);
        let selection = if matches!(action, Action::Install { .. }) {
            match choose(&opts, self.json, &bundle, &herdr) {
                Ok(Some(selection)) => selection,
                Ok(None) => {
                    eprintln!("dbot: install cancelled, nothing changed");
                    return ExitCode::FAILURE;
                }
                Err(err) => return crate::fail(format_args!("skill: {err}")),
            }
        } else {
            Selection::default()
        };
        let installing = matches!(action, Action::Install { .. });
        let report = (|| {
            // Serialize writes across the skill, the integration bundle, and their links.
            if installing {
                fs::create_dir_all(data)?;
            }
            let lock = if matches!(action, Action::Status) {
                None
            } else {
                optional(File::open(data))?
            };
            if let Some(lock) = &lock {
                lock.lock()?;
            }
            bundle.apply(data, &prompt, action, &selection)?;
            let mut report = bundle.status(&home, &prompt)?;
            let herdr_action = if installing && !selection.on("herdr") {
                Action::Status
            } else {
                action
            };
            let (integrations, update) = herdr.apply(herdr_action)?;
            report["integrations"] = integrations;
            report["integrations_update"] = json!(update);
            let mut allowlist = Vec::new();
            for path in bundle.omp_configs() {
                let backup = if installing && selection.allowlist && selection.on("omp") {
                    allowlist::add(&path)?
                } else {
                    None
                };
                allowlist.push(json!({
                    "id": "omp_allowlist", "harness": "OMP allowlist", "path": path,
                    "status": allowlist::state(&path)?.name(), "backup": backup,
                }));
            }
            report["allowlist"] = json!(allowlist);
            if let Some(agent) = selection.agent.as_deref().filter(|_| installing) {
                report["default_agent"] = json!({
                    "agent": agent, "path": config,
                    "written": write_default_agent(config, agent)?,
                });
            }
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
                let mut previous = "";
                for row in ["targets", "integrations", "allowlist"]
                    .iter()
                    .flat_map(|key| report[key].as_array().into_iter().flatten())
                {
                    let harness = row["harness"].as_str().unwrap_or("Herdr");
                    if harness != previous {
                        println!("{harness}:");
                        previous = harness;
                    }
                    let path = row["path"].as_str().unwrap_or_default();
                    let status = row["status"].as_str().unwrap_or_default();
                    if let Some(reason) = row["reason"].as_str() {
                        println!("  {path}: {status} ({reason})");
                    } else {
                        println!("  {path}: {status}");
                    }
                    if let Some(backup) = row["backup"].as_str() {
                        println!("    backup: {backup}");
                    }
                }
                if let Some(agent) = report["default_agent"].as_object() {
                    let written = agent["written"].as_bool().unwrap_or(false);
                    println!(
                        "Default worker agent: {} ({})",
                        agent["agent"].as_str().unwrap_or_default(),
                        if written {
                            "written to config.toml"
                        } else {
                            "config.toml exists, unchanged"
                        },
                    );
                }
            }
            Err(err) => return crate::fail(format_args!("skill: {err}")),
        }
        ExitCode::SUCCESS
    }
}

/// Interactive only on a terminal and when nothing was chosen by flags.
fn choose(
    opts: &InstallOpts,
    json: bool,
    bundle: &Bundle,
    herdr: &herdr::Herdr,
) -> io::Result<Option<Selection>> {
    let explicit = !opts.only.is_empty() || !opts.skip.is_empty() || opts.no_omp_allowlist;
    let (stdin, stdout) = (io::stdin(), io::stdout());
    if opts.yes || json || explicit || !(stdin.is_terminal() && stdout.is_terminal()) {
        return Selection::from_opts(opts).map(Some);
    }
    let detected = picker::HARNESSES
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| {
            bundle
                .targets
                .iter()
                .any(|t| t.id() == *id && t.available())
        })
        .collect();
    let mut allowlist = false;
    for path in bundle.omp_configs() {
        allowlist |= allowlist::state(&path)? == allowlist::State::NotListed;
    }
    let menu = picker::Menu {
        detected,
        herdr: herdr.detected(),
        allowlist,
        agents: ["omp", "claude", "codex"]
            .into_iter()
            .filter(|a| *a == "omp" || on_path(a))
            .collect(),
    };
    picker::run(&menu, &mut stdin.lock(), &mut stdout.lock())
}

/// A first-run default only: an existing `config.toml` is the user's.
fn write_default_agent(config: &Path, agent: &str) -> io::Result<bool> {
    if let Some(dir) = config.parent() {
        fs::create_dir_all(dir)?;
    }
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(config)
    {
        Ok(mut file) => {
            writeln!(file, "impl_agent = {agent:?}")?;
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(err) => Err(err),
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
    targets: Vec<agents::AgentTarget>,
}

impl Bundle {
    /// The `config.yml` of every OMP agent directory that exists.
    fn omp_configs(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = self
            .targets
            .iter()
            .filter(|t| t.id() == "omp" && t.available())
            .map(|t| t.root().join("config.yml"))
            .collect();
        paths.dedup();
        paths
    }

    fn apply(
        &mut self,
        data: &Path,
        prompt: &str,
        action: Action,
        selection: &Selection,
    ) -> io::Result<()> {
        if matches!(action, Action::Status) {
            return Ok(());
        }
        let (payload, _) = self.payload()?;
        if payload == Status::Conflict {
            return Ok(());
        }
        match action {
            Action::Status => unreachable!(),
            Action::Install { .. } => {
                if payload != Status::Installed {
                    self.install_payload(data, payload == Status::Outdated)?;
                }
                for target in self.targets.iter_mut().filter(|t| selection.on(t.id())) {
                    target.apply(action, &self.location, prompt, Status::Installed)?;
                }
            }
            Action::Uninstall => {
                for target in &mut self.targets {
                    target.apply(action, &self.location, prompt, payload)?;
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
    fn status(&self, home: &Path, prompt: &str) -> io::Result<Value> {
        let (payload, installed_version) = self.payload()?;
        let targets = self
            .targets
            .iter()
            .map(|target| target.status(home, &self.location, prompt, payload))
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
            .expect("target always has a parent directory")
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
            Some(false) if force => self.replace(|path| symlink(location, path)).map(|()| true),
            _ => Ok(false),
        }
    }

    fn replace(&mut self, stage_entry: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
        // Keep the previous entry outside the agent's discovery tree.
        let root = self.parent().parent().expect("entry inside an agent root");
        let name = self.path.file_name().expect("entry has a filename");
        let stage = tempfile::Builder::new()
            .prefix("dbot-skill-backup-")
            .tempdir_in(root)?;
        let staged = stage.path().join(name);
        stage_entry(&staged)?;
        rename(&staged, &self.path, libc::RENAME_EXCHANGE)?;
        self.backup = Some(stage.keep().join(name));
        Ok(())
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
        for command in [
            Command::Install(InstallOpts {
                force: true,
                ..Default::default()
            }),
            Command::Uninstall,
        ] {
            assert_ne!(
                Skill {
                    json: false,
                    command
                }
                .run_as(&data, &temp.path().join("config.toml"), 0),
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
            targets: Vec::new(),
        };
        let prompt = agents::prompt(&bundle.location);
        fs::create_dir(&bundle.location).unwrap();
        let user_file = bundle.location.join("user.md");
        fs::write(&user_file, "foreign").unwrap();
        assert!(bundle.payload().unwrap().0 == Status::Conflict);
        let all = Selection::default();
        bundle
            .apply(root.path(), &prompt, Action::Install { force: true }, &all)
            .unwrap();
        bundle
            .apply(root.path(), &prompt, Action::Uninstall, &all)
            .unwrap();
        assert_eq!(
            bundle.status(root.path(), &prompt).unwrap()["payload"],
            "conflict"
        );
        assert_eq!(fs::read_to_string(user_file).unwrap(), "foreign");

        fs::write(bundle.location.join("VERSION"), "0.0.1+0000000000000000\n").unwrap();
        assert!(bundle.payload().unwrap().0 == Status::Outdated);
    }
}
