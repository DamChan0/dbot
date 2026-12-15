use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{Action, Status, Target, optional};

const MARKER: &str = "<!-- dbot managed command -->";

pub(super) struct AgentTarget {
    target: Target,
    harness: &'static str,
    root: PathBuf,
    available: bool,
    command: Option<&'static str>,
}

fn dir(home: &Path, var: &str, fallback: &str) -> PathBuf {
    let Some(value) = std::env::var_os(var).filter(|p| !p.is_empty()) else {
        return home.join(fallback);
    };
    let path = PathBuf::from(value);
    home.join(path.strip_prefix("~").unwrap_or(&path))
}

pub(super) fn discover(home: &Path) -> io::Result<Vec<AgentTarget>> {
    let omp = dir(home, "PI_CONFIG_DIR", ".omp");
    let pi = dir(home, "PI_CODING_AGENT_DIR", ".pi/agent");
    let codex = dir(home, "CODEX_HOME", ".codex");
    let claude = dir(home, "CLAUDE_CONFIG_DIR", ".claude");
    let gemini = home.join(".gemini");
    let grok = home.join(".grok");
    let shared = home.join(".agents");
    let mut targets = vec![AgentTarget::new(
        "agents",
        "Shared",
        &shared,
        "skills/dbot",
        None,
    )];
    targets[0].available |= [&omp, &pi, &codex, &gemini, &grok]
        .iter()
        .any(|p| p.is_dir());
    targets.extend([
        AgentTarget::new("claude", "Claude Code", &claude, "skills/dbot", None),
        AgentTarget::new(
            "claude",
            "Claude Code",
            &claude,
            "commands/dbot.md",
            Some("/dbot"),
        ),
        AgentTarget::new(
            "omp",
            "OMP",
            &omp.join("agent"),
            "commands/dbot.md",
            Some("/dbot"),
        ),
    ]);
    if let Some(profiles) = optional(fs::read_dir(omp.join("profiles")))? {
        let mut roots = Vec::new();
        for entry in profiles {
            let agent = entry?.path().join("agent");
            if agent.is_dir() {
                roots.push(agent);
            }
        }
        roots.sort_unstable();
        targets.extend(
            roots.iter().map(|root| {
                AgentTarget::new("omp", "OMP", root, "commands/dbot.md", Some("/dbot"))
            }),
        );
    }
    targets.extend([
        AgentTarget::new("codex", "Codex", &codex, "skills/dbot", None),
        AgentTarget::new("pi", "Pi", &pi, "skills/dbot", None),
        AgentTarget::new("gemini", "Gemini CLI", &gemini, "skills/dbot", None),
        AgentTarget::new(
            "cursor",
            "Cursor",
            &home.join(".cursor"),
            "skills/dbot",
            None,
        ),
    ]);
    Ok(targets)
}

pub(super) fn prompt(location: &Path) -> String {
    format!(
        "---\ndescription: Delegate a task with Dbot\nargument-hint: <task>\n---\n{MARKER}\n\
         Read and follow the Dbot skill at `{}` first. Process these arguments as the user request: $ARGUMENTS\n",
        location.join("SKILL.md").display()
    )
}

impl AgentTarget {
    pub(super) fn id(&self) -> &'static str {
        self.target.id
    }

    pub(super) fn available(&self) -> bool {
        self.available
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    fn new(
        id: &'static str,
        harness: &'static str,
        root: &Path,
        relative: &str,
        command: Option<&'static str>,
    ) -> Self {
        Self {
            target: Target {
                id,
                path: root.join(relative),
                backup: None,
            },
            harness,
            root: root.to_owned(),
            available: root.is_dir(),
            command,
        }
    }

    fn state(&self, location: &Path, prompt: &str, payload: Status) -> io::Result<Status> {
        if !self.available {
            return Ok(Status::Skipped);
        }
        if self.command.is_none() {
            return Ok(match self.target.points_to(location)? {
                Some(true) => payload,
                Some(false) => Status::Conflict,
                None => Status::Missing,
            });
        }
        let Some(metadata) = optional(fs::symlink_metadata(&self.target.path))? else {
            return Ok(Status::Missing);
        };
        if !metadata.is_file() {
            return Ok(Status::Conflict);
        }
        let mut bytes = Vec::new();
        File::open(&self.target.path)?
            .take(8192)
            .read_to_end(&mut bytes)?;
        if !bytes
            .split(|&b| b == b'\n')
            .any(|line| line == MARKER.as_bytes())
        {
            return Ok(Status::Conflict);
        }
        Ok(
            if bytes == prompt.as_bytes() && metadata.len() == prompt.len() as u64 {
                Status::Installed
            } else {
                Status::Outdated
            },
        )
    }

    pub(super) fn apply(
        &mut self,
        action: Action,
        location: &Path,
        prompt: &str,
        payload: Status,
    ) -> io::Result<()> {
        let state = self.state(location, prompt, payload)?;
        match action {
            Action::Install { force }
                if state == Status::Missing
                    || state == Status::Outdated
                    || (force && state == Status::Conflict) =>
            {
                fs::create_dir_all(self.target.parent())?;
                if self.command.is_none() {
                    self.target.install(location, force)?;
                } else if state == Status::Conflict {
                    self.target.replace(|path| fs::write(path, prompt))?;
                } else {
                    let mut file = tempfile::NamedTempFile::new_in(self.target.parent())?;
                    file.write_all(prompt.as_bytes())?;
                    if state == Status::Missing {
                        file.persist_noclobber(&self.target.path)?;
                    } else {
                        file.persist(&self.target.path)?;
                    }
                }
            }
            Action::Uninstall
                if self.command.is_some()
                    && matches!(state, Status::Installed | Status::Outdated) =>
            {
                fs::remove_file(&self.target.path)?;
            }
            Action::Uninstall
                if self.command.is_none() && self.target.points_to(location)? == Some(true) =>
            {
                fs::remove_file(&self.target.path)?;
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn status(
        &self,
        home: &Path,
        location: &Path,
        prompt: &str,
        payload: Status,
    ) -> io::Result<Value> {
        let reason = (!self.available).then(|| match self.root.strip_prefix(home) {
            Ok(relative) => format!("~/{} not found", relative.display()),
            Err(_) => format!("{} not found", self.root.display()),
        });
        Ok(json!({
            "id": self.target.id, "harness": self.harness,
            "entry": self.command.unwrap_or("Skill"), "path": self.target.path.to_string_lossy(),
            "status": self.state(location, prompt, payload)?.name(), "available": self.available,
            "reason": reason, "backup": self.target.backup.as_ref().map(|p| p.to_string_lossy()),
        }))
    }
}
