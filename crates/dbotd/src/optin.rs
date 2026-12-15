//! Worker opt-ins. Workers start slim (no MCP servers, no skills); `--mcp NAME` and
//! `--skill NAME` give back only the named ones. The names are read from the user's own
//! harness configs, so an unknown name fails at submit time instead of being ignored.
use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt, symlink};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

type Argv = Vec<Box<str>>;
pub type Env = Vec<(&'static str, String)>;

/// Names end up in file paths and config keys.
pub fn valid_name(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Validates and de-duplicates names from a request, keeping the first occurrence.
pub fn normalize(kind: &str, names: Vec<Box<str>>) -> Result<Vec<Box<str>>, String> {
    let mut out: Vec<Box<str>> = Vec::with_capacity(names.len());
    for n in names {
        if !valid_name(&n) {
            return Err(format!("invalid {kind} name {n:?}"));
        }
        if !out.contains(&n) {
            out.push(n);
        }
    }
    Ok(out)
}

fn json_servers(path: &Path) -> BTreeMap<String, Value> {
    let doc: Option<Value> = fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    match doc.and_then(|d| d.get("mcpServers").cloned()) {
        Some(Value::Object(m)) => m.into_iter().collect(),
        _ => BTreeMap::new(),
    }
}

/// The MCP servers the harness would load for this user, by name.
fn servers(home: &Path, agent: &str) -> BTreeMap<String, Value> {
    match agent {
        "claude" => json_servers(&home.join(".claude.json")),
        // omp also discovers the Claude config; its own file wins on a name clash.
        "omp" => {
            let mut all = json_servers(&home.join(".claude.json"));
            all.extend(json_servers(&home.join(".omp/agent/mcp.json")));
            all
        }
        "codex" => fs::read_to_string(home.join(".codex/config.toml"))
            .ok()
            .and_then(|s| s.parse::<toml::Table>().ok())
            .and_then(|t| match t.get("mcp_servers") {
                Some(toml::Value::Table(m)) => {
                    Some(m.keys().map(|k| (k.clone(), Value::Null)).collect())
                }
                _ => None,
            })
            .unwrap_or_default(),
        _ => BTreeMap::new(),
    }
}

fn skill_dirs(agent: &str) -> &'static [&'static str] {
    match agent {
        "omp" => &[".omp/agent/skills", ".agents/skills", ".claude/skills"],
        "claude" => &[".claude/skills"],
        _ => &[".codex/skills", ".agents/skills"],
    }
}

fn find_skill(home: &Path, agent: &str, name: &str) -> Option<PathBuf> {
    skill_dirs(agent)
        .iter()
        .map(|d| home.join(d).join(name))
        .find(|p| p.join("SKILL.md").is_file())
}

fn supported(agent: &str) -> bool {
    matches!(agent, "omp" | "claude" | "codex")
}

/// Every named server and skill must exist for each agent that will run the work.
pub fn check(
    home: &Path,
    agents: &[&str],
    mcp: &[Box<str>],
    skills: &[Box<str>],
) -> Result<(), String> {
    if mcp.is_empty() && skills.is_empty() {
        return Ok(());
    }
    for &agent in agents {
        if agent == "fake" {
            continue;
        }
        if !supported(agent) {
            return Err(format!("agent {agent:?} does not support --mcp/--skill"));
        }
        let known = servers(home, agent);
        if let Some(n) = mcp.iter().find(|n| !known.contains_key(&***n)) {
            let list: Vec<_> = known.keys().map(String::as_str).collect();
            return Err(format!(
                "unknown MCP server {n:?} for {agent} (configured: {})",
                list.join(", ")
            ));
        }
        if let Some(n) = skills.iter().find(|n| find_skill(home, agent, n).is_none()) {
            return Err(format!(
                "unknown skill {n:?} for {agent} (no {n}/SKILL.md under {})",
                skill_dirs(agent).join(", ")
            ));
        }
    }
    Ok(())
}

fn write_private(path: &Path, value: &Value) -> Result<(), String> {
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    f.write_all(value.to_string().as_bytes())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Adapts a slim launch command to the task's opt-ins. `task_dir` holds the generated
/// files. Returns the environment the harness needs.
pub fn apply(
    home: &Path,
    agent: &str,
    cmd: &mut Argv,
    task_dir: &Path,
    mcp: &[Box<str>],
    skills: &[Box<str>],
) -> Result<Env, String> {
    let mut env = Env::new();
    let pick = |all: &BTreeMap<String, Value>| -> Result<serde_json::Map<String, Value>, String> {
        mcp.iter()
            .map(|n| {
                all.get(&**n)
                    .map(|v| (n.to_string(), v.clone()))
                    .ok_or_else(|| format!("unknown MCP server {n:?} for {agent}"))
            })
            .collect()
    };
    match agent {
        "omp" => {
            if !skills.is_empty() {
                cmd.retain(|a| &**a != "--no-skills");
                cmd.push(format!("--skills={}", skills.join(",")).into());
            }
            // omp has no flag to drop MCP servers, so it runs on a copy of its agent dir
            // whose mcp.json lists the opted-in servers and denies every other one.
            let src = home.join(".omp/agent");
            if src.is_dir() {
                let all = servers(home, "omp");
                let chosen = pick(&all)?;
                let denied: Vec<&String> =
                    all.keys().filter(|k| !chosen.contains_key(*k)).collect();
                let dst = task_dir.join("omp-agent");
                let _ = fs::remove_dir_all(&dst);
                fs::create_dir_all(&dst).map_err(|e| e.to_string())?;
                for entry in fs::read_dir(&src).map_err(|e| e.to_string())? {
                    let entry = entry.map_err(|e| e.to_string())?;
                    let name = entry.file_name();
                    if !name.to_string_lossy().starts_with("mcp.json") {
                        symlink(entry.path(), dst.join(&name)).map_err(|e| e.to_string())?;
                    }
                }
                write_private(
                    &dst.join("mcp.json"),
                    &json!({"mcpServers": chosen, "disabledServers": denied}),
                )?;
                env.push(("PI_CODING_AGENT_DIR", dst.to_string_lossy().into_owned()));
            }
        }
        "claude" => {
            if !skills.is_empty() {
                cmd.retain(|a| &**a != "--disable-slash-commands");
                let plugin = task_dir.join("claude-skills");
                let _ = fs::remove_dir_all(&plugin);
                fs::create_dir_all(plugin.join(".claude-plugin")).map_err(|e| e.to_string())?;
                fs::create_dir_all(plugin.join("skills")).map_err(|e| e.to_string())?;
                fs::write(
                    plugin.join(".claude-plugin/plugin.json"),
                    json!({"name": "dbot-skills", "version": "0.0.0", "description": "skills opted into with dbot --skill"}).to_string(),
                )
                .map_err(|e| e.to_string())?;
                for n in skills {
                    let dir = find_skill(home, agent, n)
                        .ok_or_else(|| format!("unknown skill {n:?} for claude"))?;
                    symlink(dir, plugin.join("skills").join(&**n)).map_err(|e| e.to_string())?;
                }
                cmd.extend([
                    "--plugin-dir".into(),
                    plugin.to_string_lossy().into_owned().into(),
                ]);
            }
            if !mcp.is_empty() {
                let file = task_dir.join("mcp.json");
                write_private(&file, &json!({"mcpServers": pick(&servers(home, agent))?}))?;
                // --mcp-config takes any number of values: end it with a flag so the
                // prompt that follows is not read as another config file.
                cmd.retain(|a| &**a != "--strict-mcp-config");
                cmd.extend([
                    "--mcp-config".into(),
                    file.to_string_lossy().into_owned().into(),
                    "--strict-mcp-config".into(),
                ]);
            }
        }
        "codex" => {
            // No flag drops MCP servers, so every configured one that is not opted in is
            // switched off. Skills stay as the user has them: the slim launch does not
            // remove codex skills, so there is nothing to re-enable.
            for name in servers(home, agent)
                .keys()
                .filter(|k| !mcp.iter().any(|m| &**m == k.as_str()))
            {
                let key = if valid_name(name) {
                    name.clone()
                } else {
                    format!("{name:?}")
                };
                cmd.extend([
                    "-c".into(),
                    format!("mcp_servers.{key}.enabled=false").into(),
                ]);
            }
        }
        _ => {}
    }
    Ok(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> tempfile::TempDir {
        let h = tempfile::tempdir().unwrap();
        let p = h.path();
        fs::create_dir_all(p.join(".omp/agent")).unwrap();
        fs::write(p.join(".omp/agent/agent.db"), "db").unwrap();
        fs::write(
            p.join(".omp/agent/mcp.json"),
            r#"{"mcpServers":{"blender":{"command":"b"},"hermes":{"command":"h"}}}"#,
        )
        .unwrap();
        fs::write(
            p.join(".claude.json"),
            r#"{"mcpServers":{"blender":{"command":"cb"},"tripo":{"command":"t"}}}"#,
        )
        .unwrap();
        fs::create_dir_all(p.join(".codex")).unwrap();
        fs::write(
            p.join(".codex/config.toml"),
            "[mcp_servers.blender]\ncommand=\"b\"\n[mcp_servers.hermes]\ncommand=\"h\"\n",
        )
        .unwrap();
        for d in [
            ".agents/skills/dbot",
            ".claude/skills/dbot",
            ".claude/skills/other",
        ] {
            fs::create_dir_all(p.join(d)).unwrap();
            fs::write(p.join(d).join("SKILL.md"), "x").unwrap();
        }
        h
    }

    fn argv(a: &[&str]) -> Argv {
        a.iter().map(|&s| s.into()).collect()
    }

    fn names(a: &[&str]) -> Vec<Box<str>> {
        a.iter().map(|&s| s.into()).collect()
    }

    #[test]
    fn unknown_names_are_rejected_per_agent() {
        let h = home();
        let ok = |a, m: &[&str], s: &[&str]| check(h.path(), &[a], &names(m), &names(s));
        assert!(ok("omp", &["blender", "tripo"], &["dbot"]).is_ok());
        assert!(ok("claude", &["tripo"], &["other"]).is_ok());
        assert!(
            ok("claude", &["hermes"], &[])
                .unwrap_err()
                .contains("hermes")
        );
        assert!(ok("codex", &["tripo"], &[]).unwrap_err().contains("tripo"));
        assert!(ok("codex", &[], &["other"]).unwrap_err().contains("other"));
        assert!(ok("omp", &[], &["nope"]).unwrap_err().contains("nope"));
        assert!(ok("fake", &["x"], &[]).is_ok());
        assert!(!valid_name("../x") && !valid_name(".x") && valid_name("a-b_c.1"));
    }

    #[test]
    fn omp_gets_only_the_opted_in_skills_and_servers() {
        let h = home();
        let task = tempfile::tempdir().unwrap();
        let mut cmd = argv(&["omp", "--no-skills", "--no-rules"]);
        let env = apply(
            h.path(),
            "omp",
            &mut cmd,
            task.path(),
            &names(&["hermes"]),
            &names(&["dbot", "other"]),
        )
        .unwrap();
        assert_eq!(cmd, argv(&["omp", "--no-rules", "--skills=dbot,other"]));
        let dir = PathBuf::from(&env[0].1);
        assert_eq!(env[0].0, "PI_CODING_AGENT_DIR");
        let cfg: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("mcp.json")).unwrap()).unwrap();
        assert_eq!(cfg["mcpServers"], json!({"hermes": {"command": "h"}}));
        assert_eq!(cfg["disabledServers"], json!(["blender", "tripo"]));
        assert!(dir.join("agent.db").is_symlink());
        // Without opt-ins the skill flag stays and every server is denied.
        let mut cmd = argv(&["omp", "--no-skills"]);
        let env = apply(h.path(), "omp", &mut cmd, task.path(), &[], &[]).unwrap();
        assert_eq!(cmd, argv(&["omp", "--no-skills"]));
        let cfg: Value = serde_json::from_str(
            &fs::read_to_string(PathBuf::from(&env[0].1).join("mcp.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(cfg["mcpServers"], json!({}));
        assert_eq!(cfg["disabledServers"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn claude_gets_a_config_with_only_the_named_servers() {
        let h = home();
        let task = tempfile::tempdir().unwrap();
        let mut cmd = argv(&["claude", "--strict-mcp-config", "--disable-slash-commands"]);
        apply(
            h.path(),
            "claude",
            &mut cmd,
            task.path(),
            &names(&["tripo"]),
            &names(&["other"]),
        )
        .unwrap();
        let at = cmd.iter().position(|a| &**a == "--mcp-config").unwrap();
        // A flag right after the value keeps the variadic option from taking the prompt.
        assert_eq!(&*cmd[at + 2], "--strict-mcp-config");
        assert_eq!(
            cmd.iter()
                .filter(|a| &***a == "--strict-mcp-config")
                .count(),
            1
        );
        assert!(!cmd.iter().any(|a| &**a == "--disable-slash-commands"));
        let cfg: Value = serde_json::from_str(&fs::read_to_string(&*cmd[at + 1]).unwrap()).unwrap();
        assert_eq!(cfg, json!({"mcpServers": {"tripo": {"command": "t"}}}));
        let plugin = cmd.iter().position(|a| &**a == "--plugin-dir").unwrap();
        assert!(
            Path::new(&*cmd[plugin + 1])
                .join("skills/other/SKILL.md")
                .is_file()
        );
        assert!(!Path::new(&*cmd[plugin + 1]).join("skills/dbot").exists());
    }

    #[test]
    fn codex_disables_every_server_but_the_named_ones() {
        let h = home();
        let task = tempfile::tempdir().unwrap();
        let mut cmd = argv(&["codex", "exec"]);
        apply(
            h.path(),
            "codex",
            &mut cmd,
            task.path(),
            &names(&["hermes"]),
            &[],
        )
        .unwrap();
        assert_eq!(
            cmd,
            argv(&["codex", "exec", "-c", "mcp_servers.blender.enabled=false"])
        );
    }
}
