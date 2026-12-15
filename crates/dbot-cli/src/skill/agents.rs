use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{Action, Status, Target, optional};

const MARKER: &str = "<!-- dbot managed command -->";
const EXTENSION_MARKER: &str = "// dbot managed extension";
/// One source for OMP and Pi; `@@HARNESS@@` becomes the harness id at install time.
const EXTENSION: &str = include_str!("dbot-mode.js");

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A symlink to the bundled skill.
    Skill,
    /// `/dbot <task>`.
    Command,
    /// `/dbot-mode on|off|status`.
    ModeCommand,
    /// The dbot-mode extension (OMP, Pi).
    Extension,
}

impl Kind {
    fn entry(self) -> &'static str {
        match self {
            Self::Skill => "Skill",
            Self::Command => "/dbot",
            Self::ModeCommand => "/dbot-mode",
            Self::Extension => "dbot-mode extension",
        }
    }

    fn marker(self) -> &'static str {
        if self == Self::Extension {
            EXTENSION_MARKER
        } else {
            MARKER
        }
    }
}

pub(super) struct AgentTarget {
    target: Target,
    harness: &'static str,
    root: PathBuf,
    available: bool,
    kind: Kind,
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
    let mut shared = AgentTarget::new("agents", "Shared", &shared, "skills/dbot", Kind::Skill);
    shared.available |= [&omp, &pi, &codex, &gemini, &grok]
        .iter()
        .any(|p| p.is_dir());
    let mut roots = vec![omp.join("agent")];
    if let Some(profiles) = optional(fs::read_dir(omp.join("profiles")))? {
        let mut profile_roots = Vec::new();
        for entry in profiles {
            let agent = entry?.path().join("agent");
            if agent.is_dir() {
                profile_roots.push(agent);
            }
        }
        profile_roots.sort_unstable();
        roots.extend(profile_roots);
    }
    let mut targets = vec![
        shared,
        AgentTarget::new("claude", "Claude Code", &claude, "skills/dbot", Kind::Skill),
        AgentTarget::new(
            "claude",
            "Claude Code",
            &claude,
            "commands/dbot.md",
            Kind::Command,
        ),
        AgentTarget::new(
            "claude",
            "Claude Code",
            &claude,
            "commands/dbot-mode.md",
            Kind::ModeCommand,
        ),
    ];
    for root in &roots {
        targets.extend([
            AgentTarget::new("omp", "OMP", root, "commands/dbot.md", Kind::Command),
            AgentTarget::new(
                "omp",
                "OMP",
                root,
                "commands/dbot-mode.md",
                Kind::ModeCommand,
            ),
            AgentTarget::new(
                "omp",
                "OMP",
                root,
                "extensions/dbot-mode.ts",
                Kind::Extension,
            ),
        ]);
    }
    targets.extend([
        AgentTarget::new("codex", "Codex", &codex, "skills/dbot", Kind::Skill),
        AgentTarget::new("pi", "Pi", &pi, "skills/dbot", Kind::Skill),
        AgentTarget::new("pi", "Pi", &pi, "extensions/dbot-mode.js", Kind::Extension),
        AgentTarget::new("gemini", "Gemini CLI", &gemini, "skills/dbot", Kind::Skill),
        AgentTarget::new(
            "cursor",
            "Cursor",
            &home.join(".cursor"),
            "skills/dbot",
            Kind::Skill,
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

/// `/dbot-mode`: OMP and Pi answer it from the extension; this file is Claude Code's whole
/// implementation and the fallback where the extension is not loaded.
fn mode_prompt(location: &Path) -> String {
    format!(
        "---\ndescription: Turn dbot mode on or off for this session\nargument-hint: on|off|status\n---\n{MARKER}\n\
         Read the \"Dbot mode\" section of the Dbot skill at `{}`, then handle `/dbot-mode $ARGUMENTS` exactly as it says.\n",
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
        kind: Kind,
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
            kind,
        }
    }

    /// What this target's file should contain.
    fn content(&self, location: &Path, prompt: &str) -> String {
        match self.kind {
            Kind::Skill => String::new(),
            Kind::Command => prompt.to_owned(),
            Kind::ModeCommand => mode_prompt(location),
            Kind::Extension => EXTENSION.replace("@@HARNESS@@", self.target.id),
        }
    }

    fn state(&self, location: &Path, prompt: &str, payload: Status) -> io::Result<Status> {
        if !self.available {
            return Ok(Status::Skipped);
        }
        if self.kind == Kind::Skill {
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
        let content = self.content(location, prompt);
        let mut bytes = Vec::new();
        File::open(&self.target.path)?
            .take(content.len() as u64 + 1)
            .read_to_end(&mut bytes)?;
        if !bytes
            .split(|&b| b == b'\n')
            .any(|line| line == self.kind.marker().as_bytes())
        {
            return Ok(Status::Conflict);
        }
        Ok(
            if bytes == content.as_bytes() && metadata.len() == content.len() as u64 {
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
                if self.kind == Kind::Skill {
                    self.target.install(location, force)?;
                } else if state == Status::Conflict {
                    let content = self.content(location, prompt);
                    self.target.replace(|path| fs::write(path, content))?;
                } else {
                    let mut file = tempfile::NamedTempFile::new_in(self.target.parent())?;
                    file.write_all(self.content(location, prompt).as_bytes())?;
                    if state == Status::Missing {
                        file.persist_noclobber(&self.target.path)?;
                    } else {
                        file.persist(&self.target.path)?;
                    }
                }
            }
            Action::Uninstall
                if self.kind != Kind::Skill
                    && matches!(state, Status::Installed | Status::Outdated) =>
            {
                fs::remove_file(&self.target.path)?;
            }
            Action::Uninstall
                if self.kind == Kind::Skill && self.target.points_to(location)? == Some(true) =>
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
            "entry": self.kind.entry(), "path": self.target.path.to_string_lossy(),
            "status": self.state(location, prompt, payload)?.name(), "available": self.available,
            "reason": reason, "backup": self.target.backup.as_ref().map(|p| p.to_string_lossy()),
        }))
    }
}
