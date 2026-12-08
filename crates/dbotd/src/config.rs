use std::collections::BTreeMap;
use std::path::Path;

use dbot_core::Role;
use dbot_core::mission::Policy;
use serde::{Deserialize, Deserializer};

/// Bundled fake worker (canned results, no model): `impl_agent = "fake"`.
pub const FAKE_WORKER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/fake-worker.sh");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackendChoice {
    /// Orca if its runtime is reachable, else PTY.
    Auto,
    Pty,
    Orca,
}

/// Worker command; the rendered prompt is appended as the last argument.
#[derive(Clone, Debug)]
pub struct Agent {
    pub name: Box<str>,
    pub cmd: Vec<Box<str>>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct Config {
    pub backend: BackendChoice,
    pub max_workers: u8,
    pub max_rounds: u8,
    pub task_timeout_min: u32,
    pub plan_approval: bool,
    pub impl_agent: Box<str>,
    pub review_agent: Box<str>,
    pub ring_bytes: usize,
    #[serde(deserialize_with = "agents")]
    pub agents: Vec<Agent>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            backend: BackendChoice::Auto,
            max_workers: 4,
            max_rounds: 3,
            task_timeout_min: 45,
            plan_approval: true,
            impl_agent: "omp".into(),
            review_agent: "codex".into(),
            ring_bytes: 65536,
            agents: default_agents(),
        }
    }
}

fn default_agents() -> Vec<Agent> {
    let a = |name: &str, cmd: &[&str]| Agent {
        name: name.into(),
        cmd: cmd.iter().map(|&s| s.into()).collect(),
    };
    // Interactive CLIs with the prompt as the initial message: the session stays open,
    // so QA rework and answers can be typed into it. Nobody sits at a worker's terminal,
    // so tool approval prompts are turned off (workers run tools unattended).
    vec![
        a("omp", &["omp", "--auto-approve"]),
        a("claude", &["claude", "--dangerously-skip-permissions"]),
        a(
            "codex",
            &["codex", "--dangerously-bypass-approvals-and-sandbox"],
        ),
        a("fake", &["sh", FAKE_WORKER]),
    ]
}

/// `[agents.<name>] cmd = [...]` entries override/extend the built-ins.
fn agents<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Agent>, D::Error> {
    #[derive(Deserialize)]
    struct Entry {
        cmd: Vec<Box<str>>,
    }
    let mut out = default_agents();
    for (name, e) in BTreeMap::<Box<str>, Entry>::deserialize(d)? {
        match out.iter_mut().find(|a| a.name == name) {
            Some(a) => a.cmd = e.cmd,
            None => out.push(Agent { name, cmd: e.cmd }),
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
        if role == Role::QaReview {
            &self.review_agent
        } else {
            &self.impl_agent
        }
    }

    pub fn agent_cmd(&self, name: &str) -> Option<&[Box<str>]> {
        self.agents
            .iter()
            .find(|a| &*a.name == name)
            .map(|a| a.cmd.as_slice())
            .filter(|c| !c.is_empty())
    }

    /// Both agents become the bundled fake worker.
    pub fn use_fake(&mut self) {
        self.impl_agent = "fake".into();
        self.review_agent = "fake".into();
    }
}

/// Missing file = defaults. A broken file is reported and ignored.
pub fn load(path: &Path) -> Config {
    match std::fs::read_to_string(path) {
        Ok(s) => toml::from_str(&s).unwrap_or_else(|e| {
            eprintln!("dbotd: ignoring {}: {e}", path.display());
            Config::default()
        }),
        Err(_) => Config::default(),
    }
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
        assert_eq!(c.backend, BackendChoice::Auto);
        assert_eq!(c.agent_cmd("omp").unwrap().len(), 2);
        assert!(c.agent_cmd("x").is_some() && c.agent_cmd("codex").is_some());
        assert_eq!(c.agent_for(Role::QaReview), "codex");
    }
}
