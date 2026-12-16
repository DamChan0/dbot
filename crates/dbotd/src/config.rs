use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use dbot_core::Role;
use dbot_core::mission::Policy;
use serde::{Deserialize, Deserializer};

/// Bundled development-test worker (canned results, no model).
pub const FAKE_WORKER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/fake-worker.sh");
/// Bundled fake lead: turns a chat message into `dbot mission create`.
const FAKE_LEAD: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/fake-lead.sh");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackendChoice {
    Pty,
    Orca,
    Herdr,
}

/// What happens to a task that runs longer than `task_timeout_min`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TimeoutAction {
    /// Show it as stalled; a late result is still accepted.
    Mark,
    /// Stop the worker and block the task (`dbot retry` runs it again).
    Kill,
}

/// Worker command; the instruction to read the prompt file is appended as the last argument.
#[derive(Clone, Debug)]
pub struct Agent {
    pub name: Box<str>,
    pub cmd: Vec<Box<str>>,
    /// Non-interactive variant for roles that are never resumed (all but impl), so no
    /// interactive dialog can stall them. Empty or absent: `cmd` is used.
    pub oneshot_cmd: Option<Vec<Box<str>>>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Difficulty {
    Simple,
    Moderate,
    Complex,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Routing {
    simple: Option<Box<str>>,
    moderate: Option<Box<str>>,
    complex: Option<Box<str>>,
}

impl Routing {
    pub fn model(&self, difficulty: Difficulty) -> Option<&str> {
        match difficulty {
            Difficulty::Simple => self.simple.as_deref(),
            Difficulty::Moderate => self.moderate.as_deref(),
            Difficulty::Complex => self.complex.as_deref(),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub backend: BackendChoice,
    pub max_workers: u8,
    /// Cap on running workers across all missions (`max_workers` still limits one mission).
    pub max_total_workers: u8,
    pub max_rounds: u8,
    /// Finished missions kept in the active list; the oldest beyond this go to history.
    pub keep_finished: usize,
    /// Missions kept in history; the oldest beyond this are deleted with their files.
    pub history_limit: usize,
    /// Absolute cap on a task's run time (see `timeout_action`).
    pub task_timeout_min: u32,
    pub timeout_action: TimeoutAction,
    /// A running worker silent this long gets one nudge; silent as long again, it is
    /// stalled (`timeout_action` applies). 0 turns idle detection off.
    pub idle_nudge_min: u32,
    /// Length of the configured minutes; not in the file (tests shorten it). Liveness is
    /// swept every quarter of it, and a dead worker's result.json gets a sixth to arrive.
    #[serde(skip)]
    pub minute: Duration,
    pub plan_approval: bool,
    pub impl_agent: Box<str>,
    /// Model for `impl_agent` on the planner, recon, impl and QA verify/UI roles; absent
    /// = the harness default. A per-mission or retry pair wins (see `Config::model_for`).
    pub impl_model: Option<Box<str>>,
    pub review_agent: Box<str>,
    /// Model for `review_agent` on the review roles; absent = the harness default.
    pub review_model: Option<Box<str>>,
    pub ring_bytes: usize,
    /// Seconds a lead turn may run before its process group is killed.
    pub lead_timeout_secs: u64,
    /// Replaces the real lead agents (tests, the fake lead); the chat message is appended
    /// as its last argument.
    pub lead_cmd: Option<Vec<Box<str>>>,
    /// Prints the usage JSON (`omp usage -j`).
    pub usage_cmd: Vec<Box<str>>,
    /// Prints the model list JSON (`omp models --json`).
    pub models_cmd: Vec<Box<str>>,
    pub routing: Routing,
    /// Agent/model pairs offered when a worker hits a usage limit (checked against
    /// `dbot usage`; `[[fallbacks]]` replaces the list).
    pub fallbacks: Vec<Fallback>,
    #[serde(deserialize_with = "agents")]
    pub agents: Vec<Agent>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            backend: BackendChoice::Pty,
            max_workers: 4,
            max_total_workers: 8,
            max_rounds: 3,
            keep_finished: 5,
            history_limit: 30,
            task_timeout_min: 45,
            timeout_action: TimeoutAction::Mark,
            idle_nudge_min: 10,
            minute: Duration::from_secs(60),
            plan_approval: true,
            impl_agent: "omp".into(),
            impl_model: None,
            review_agent: "codex".into(),
            review_model: None,
            ring_bytes: 65536,
            lead_timeout_secs: 600,
            lead_cmd: None,
            usage_cmd: argv(&["omp", "usage", "-j"]),
            models_cmd: argv(&["omp", "models", "--json"]),
            routing: Routing::default(),
            fallbacks: default_fallbacks(),
            agents: default_agents(),
        }
    }
}

fn argv(cmd: &[&str]) -> Vec<Box<str>> {
    cmd.iter().map(|&s| s.into()).collect()
}

/// A pair `dbot retry --agent --model` can switch to; `provider` is the id the pair
/// bills against in `dbot usage`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fallback {
    pub agent: Box<str>,
    #[serde(default)]
    pub model: Box<str>,
    pub provider: Box<str>,
}

fn default_fallbacks() -> Vec<Fallback> {
    let f = |agent: &str, model: &str, provider: &str| Fallback {
        agent: agent.into(),
        model: model.into(),
        provider: provider.into(),
    };
    vec![
        f("omp", "anthropic/claude-sonnet-5-5", "anthropic"),
        f("claude", "", "anthropic"),
        f("omp", "openai-codex/gpt-6.2-sol", "openai-codex"),
        f("codex", "", "openai-codex"),
    ]
}

fn default_agents() -> Vec<Agent> {
    let a = |name: &str, cmd: &[&str], oneshot: Option<&[&str]>| Agent {
        name: name.into(),
        cmd: argv(cmd),
        oneshot_cmd: oneshot.map(argv),
    };
    // Interactive CLIs with the prompt as the initial message: the session stays open,
    // so QA rework and answers can be typed into it. Nobody sits at a worker's terminal,
    // so tool approval prompts are turned off (workers run tools unattended).
    // Codex's TUI stops at folder-trust and hook-review dialogs, so roles that are never
    // resumed run `codex exec`, which has no TUI.
    // Workers start slim: no manager AGENTS.md/skills/rules/extensions (omp), no user
    // settings/MCP/slash commands (claude), no AGENTS.md docs (codex). The worker prompt
    // carries everything a worker needs. A user `[agents.X] cmd` replaces these wholesale.
    vec![
        a(
            "omp",
            &[
                "omp",
                "--auto-approve",
                "--no-context-files",
                "--no-skills",
                "--no-rules",
                "--no-extensions",
            ],
            None,
        ),
        a(
            "claude",
            &[
                "claude",
                "--dangerously-skip-permissions",
                "--setting-sources",
                "project,local",
                "--strict-mcp-config",
                "--disable-slash-commands",
            ],
            None,
        ),
        a(
            "codex",
            &[
                "codex",
                "--dangerously-bypass-approvals-and-sandbox",
                "-c",
                "project_doc_max_bytes=0",
            ],
            Some(&[
                "codex",
                "exec",
                "--dangerously-bypass-approvals-and-sandbox",
                "--skip-git-repo-check",
                "-c",
                "project_doc_max_bytes=0",
            ]),
        ),
    ]
}

/// `[agents.<name>] cmd = [...]` / `oneshot_cmd = [...]` entries override/extend the built-ins.
fn agents<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Agent>, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Entry {
        cmd: Option<Vec<Box<str>>>,
        oneshot_cmd: Option<Vec<Box<str>>>,
    }
    let mut out = default_agents();
    for (name, e) in BTreeMap::<Box<str>, Entry>::deserialize(d)? {
        match out.iter_mut().find(|a| a.name == name) {
            Some(a) => {
                if let Some(c) = e.cmd {
                    a.cmd = c;
                }
                if e.oneshot_cmd.is_some() {
                    a.oneshot_cmd = e.oneshot_cmd;
                }
            }
            None => out.push(Agent {
                name,
                cmd: e.cmd.unwrap_or_default(),
                oneshot_cmd: e.oneshot_cmd,
            }),
        }
    }
    Ok(out)
}

impl Config {
    pub fn policy(&self) -> Policy {
        Policy {
            max_workers: self.max_workers.max(1),
            max_rounds: self.max_rounds,
            plan_approval: self.plan_approval,
        }
    }

    /// QA review defaults to a different model family than implementation.
    pub fn agent_for(&self, role: Role) -> &str {
        if role.is_review() {
            &self.review_agent
        } else {
            &self.impl_agent
        }
    }

    /// The configured model of `role`'s agent; empty = the harness default. Applies when
    /// no per-mission or retry pair picked the agent.
    pub fn model_for(&self, role: Role) -> &str {
        let model = if role.is_review() {
            &self.review_model
        } else {
            &self.impl_model
        };
        model.as_deref().unwrap_or("")
    }

    /// The reviewer the next review task uses unless its mission overrides it.
    pub fn set_reviewer(&mut self, agent: &str, model: &str) {
        self.review_agent = agent.into();
        self.review_model = Some(model).filter(|m| !m.is_empty()).map(Into::into);
    }

    /// The worker the next planner, recon, impl and QA verify/UI task uses unless its
    /// mission overrides it.
    pub fn set_worker(&mut self, agent: &str, model: &str) {
        self.impl_agent = agent.into();
        self.impl_model = Some(model).filter(|m| !m.is_empty()).map(Into::into);
    }

    /// The command `role` runs with: `oneshot_cmd` for every role but impl (only impl
    /// sessions are resumed), when the agent has one.
    pub fn agent_cmd(&self, name: &str, role: Role) -> Option<&[Box<str>]> {
        let a = self.agents.iter().find(|a| &*a.name == name)?;
        let oneshot = a
            .oneshot_cmd
            .as_deref()
            .filter(|c| role != Role::Impl && !c.is_empty());
        Some(oneshot.unwrap_or(&a.cmd)).filter(|c| !c.is_empty())
    }

    /// Workers and the lead all become the bundled fakes.
    fn use_fake(&mut self) {
        self.impl_agent = "fake".into();
        self.review_agent = "fake".into();
        self.enable_fake();
    }

    fn enable_fake(&mut self) {
        if !self.agents.iter().any(|a| a.name.as_ref() == "fake") {
            self.agents.push(Agent {
                name: "fake".into(),
                cmd: argv(&["sh", FAKE_WORKER]),
                oneshot_cmd: None,
            });
        }
        self.lead_cmd = Some(argv(&["sh", FAKE_LEAD]));
    }

    /// Both agents must exist with a command, before any mission depends on them.
    pub fn validate(&self) -> Result<(), String> {
        for name in [&self.impl_agent, &self.review_agent] {
            let a = self
                .agents
                .iter()
                .find(|a| a.name == *name)
                .ok_or_else(|| {
                    format!("unknown agent {name:?}: define it with [agents.{name}] cmd = [...]")
                })?;
            if a.cmd.is_empty() {
                return Err(format!("agent {name:?} has an empty cmd"));
            }
        }
        for model in [&self.impl_model, &self.review_model].into_iter().flatten() {
            model_ok(model)?;
        }
        Ok(())
    }
}

/// Missing file = defaults. A file that does not parse is an error: falling back to the
/// defaults would run the real agents with approvals off.
pub fn load(path: &Path, fake: bool) -> Result<Config, String> {
    let mut cfg: Config = match std::fs::read_to_string(path) {
        Ok(s) => toml::from_str(&s).map_err(|e| format!("{}: {e}", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    if fake || std::env::var_os("DBOT_FAKE").is_some_and(|v| v == "1") {
        cfg.use_fake();
    } else if std::env::var_os("DBOT_FAKE_LEAD").is_some_and(|v| v == "1") {
        cfg.enable_fake();
    } else if cfg.impl_agent.as_ref() == "fake"
        || cfg.review_agent.as_ref() == "fake"
        || cfg.agents.iter().any(|a| a.name.as_ref() == "fake")
    {
        return Err(format!(
            "{}: agent \"fake\" is only available in developer test mode",
            path.display()
        ));
    }
    cfg.validate()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(cfg)
}

/// The model ends up in an agent's argv: no option injection, nothing a shell would split.
pub fn model_ok(m: &str) -> Result<&str, String> {
    let m = m.trim();
    if m.len() > 100 || m.starts_with('-') || m.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(
            "the model must be at most 100 bytes, without spaces, and not start with '-'".into(),
        );
    }
    Ok(m)
}

/// Sets (or, with `None`, removes) a top-level key of a config file's text, keeping
/// every other line, comment and table as written.
fn set_key(text: &str, key: &str, value: Option<&str>) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    // Top-level keys end where the first table starts.
    let top = lines
        .iter()
        .position(|l| l.trim_start().starts_with('['))
        .unwrap_or(lines.len());
    let is_key = |l: &str| {
        l.trim_start()
            .strip_prefix(key)
            .is_some_and(|rest| rest.trim_start().starts_with('='))
    };
    let line = value.map(|v| {
        let quoted = v.replace('\\', "\\\\").replace('"', "\\\"");
        format!("{key} = \"{quoted}\"\n")
    });
    let mut out = String::with_capacity(text.len() + 32);
    let at = lines[..top].iter().position(|l| is_key(l));
    match at {
        Some(i) => {
            out.extend(lines[..i].iter().copied());
            out.extend(line.as_deref());
            out.extend(lines[i + 1..].iter().copied());
        }
        None => {
            let Some(line) = line else {
                return text.to_owned();
            };
            // After the last statement before the first table (comments and blanks
            // above a table stay with it).
            let after = lines[..top]
                .iter()
                .rposition(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
                .map_or(0, |i| i + 1);
            out.extend(lines[..after].iter().copied());
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&line);
            out.extend(lines[after..].iter().copied());
        }
    }
    out
}

/// Writes `review_agent`/`review_model` into the config file at `path` (created when
/// missing), keeping the other keys and comments. An empty `model` removes the key.
pub fn write_reviewer(path: &Path, agent: &str, model: &str) -> Result<(), String> {
    write_pair(path, ["review_agent", "review_model"], agent, model)
}

/// The same for `impl_agent`/`impl_model`.
pub fn write_worker(path: &Path, agent: &str, model: &str) -> Result<(), String> {
    write_pair(path, ["impl_agent", "impl_model"], agent, model)
}

fn write_pair(path: &Path, keys: [&str; 2], agent: &str, model: &str) -> Result<(), String> {
    let old = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let new = set_key(&old, keys[0], Some(agent));
    let new = set_key(&new, keys[1], Some(model).filter(|m| !m.is_empty()));
    // Never leave the user a file the engine would refuse to start with.
    toml::from_str::<Config>(&new).map_err(|e| format!("{}: {e}", path.display()))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, new)
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_agent_override() {
        let c: Config = toml::from_str(
            "max_workers = 2\n[agents.omp]\ncmd = [\"omp\", \"--auto-approve\"]\n[agents.x]\ncmd = [\"x\"]\n",
        )
        .unwrap();
        assert_eq!((c.max_workers, c.max_rounds, c.ring_bytes), (2, 3, 65536));
        assert_eq!(c.backend, BackendChoice::Pty);
        assert_eq!(c.agent_cmd("omp", Role::Impl).unwrap().len(), 2);
        assert!(c.agent_cmd("x", Role::Impl).is_some());
        assert!(c.agent_cmd("codex", Role::Impl).is_some());
        assert!(c.agent_cmd("fake", Role::Impl).is_none());
        assert_eq!(c.agent_for(Role::QaReview), "codex");
        assert_eq!(c.timeout_action, TimeoutAction::Mark);
        assert_eq!((c.idle_nudge_min, c.minute), (10, Duration::from_secs(60)));
    }

    #[test]
    fn external_backends_require_explicit_config() {
        for (value, expected) in [
            ("pty", BackendChoice::Pty),
            ("herdr", BackendChoice::Herdr),
            ("orca", BackendChoice::Orca),
        ] {
            let cfg: Config = toml::from_str(&format!("backend = {value:?}")).unwrap();
            assert_eq!(cfg.backend, expected);
        }
    }

    #[test]
    fn review_runs_codex_without_tui() {
        let c = Config::default();
        let review = c.agent_cmd(&c.review_agent, Role::QaReview).unwrap();
        assert_eq!(&*review[1], "exec");
        // Impl sessions are resumed, so they keep the interactive command.
        assert_ne!(&*c.agent_cmd("codex", Role::Impl).unwrap()[1], "exec");
        let c: Config = toml::from_str(
            "timeout_action = \"kill\"\n[agents.codex]\ncmd = [\"codex\", \"-c\", \"x=1\"]\n\
             [agents.omp]\noneshot_cmd = [\"omp\", \"-p\"]\n",
        )
        .unwrap();
        assert_eq!(c.timeout_action, TimeoutAction::Kill);
        // Overriding `cmd` keeps the built-in oneshot command, and vice versa.
        assert_eq!(&*c.agent_cmd("codex", Role::QaReview).unwrap()[1], "exec");
        assert_eq!(&*c.agent_cmd("codex", Role::Impl).unwrap()[1], "-c");
        assert_eq!(&*c.agent_cmd("omp", Role::Planner).unwrap()[1], "-p");
        assert_eq!(
            &*c.agent_cmd("omp", Role::Impl).unwrap()[1],
            "--auto-approve"
        );
    }

    #[test]
    fn broken_config_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        assert!(load(&p, false).is_ok(), "missing file = defaults");
        for (bad, needle) in [
            ("max_workers = 300\n", "line 1"),
            ("backend = \"tmux\"\n", "line 1"),
            ("backend = \"auto\"\n", "line 1"),
            ("max_workers =\n", "line 1"),
            ("plan_approval = true\nmax_worker = 1\n", "line 2"),
            ("[agents.x]\ncmdd = [\"x\"]\n", "line 2"),
            ("impl_agent = \"nope\"\n", "unknown agent \"nope\""),
            ("impl_agent = \"e\"\n[agents.e]\ncmd = []\n", "empty cmd"),
        ] {
            std::fs::write(&p, bad).unwrap();
            let e = load(&p, false).unwrap_err();
            assert!(e.contains(needle), "{bad:?}: {e}");
        }
    }

    #[test]
    fn model_precedes_by_role_and_validates() {
        let c: Config = toml::from_str("impl_model = \"a\"\nreview_model = \"b\"\n").unwrap();
        assert_eq!(c.model_for(Role::Impl), "a");
        assert_eq!(c.model_for(Role::Planner), "a");
        assert_eq!(c.model_for(Role::QaReview), "b");
        assert_eq!(Config::default().model_for(Role::QaReview), "");
        let mut c = c;
        c.review_model = Some("-x".into());
        assert!(c.validate().is_err());
    }

    #[test]
    fn write_reviewer_keeps_other_keys_and_comments() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("dbot/config.toml");
        write_reviewer(&p, "omp", "").unwrap();
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "review_agent = \"omp\"\n"
        );

        let src = "# my config\nmax_workers = 2 # keep\nreview_agent = \"codex\"\n\n# agents\n[agents.omp]\ncmd = [\"omp\"]\n";
        std::fs::write(&p, src).unwrap();
        write_reviewer(&p, "omp", "anthropic/claude-sonnet-5-5").unwrap();
        let got = std::fs::read_to_string(&p).unwrap();
        assert_eq!(
            got,
            "# my config\nmax_workers = 2 # keep\nreview_agent = \"omp\"\nreview_model = \"anthropic/claude-sonnet-5-5\"\n\n# agents\n[agents.omp]\ncmd = [\"omp\"]\n"
        );
        // A new agent drops the old model; the table and comments stay.
        write_reviewer(&p, "claude", "").unwrap();
        let got = std::fs::read_to_string(&p).unwrap();
        assert_eq!(
            got,
            "# my config\nmax_workers = 2 # keep\nreview_agent = \"claude\"\n\n# agents\n[agents.omp]\ncmd = [\"omp\"]\n"
        );
        // Only a table in the file: the keys go above it.
        std::fs::write(&p, "[routing]\nsimple = \"m\"\n").unwrap();
        write_reviewer(&p, "omp", "m").unwrap();
        let c = load(&p, false).unwrap();
        assert_eq!(
            (&*c.review_agent, c.review_model.as_deref()),
            ("omp", Some("m"))
        );
        assert_eq!(c.routing.model(Difficulty::Simple), Some("m"));
        // A file that would not parse is refused and left alone.
        std::fs::write(&p, "max_workers = \n").unwrap();
        assert!(write_reviewer(&p, "omp", "").is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "max_workers = \n");
    }
}
