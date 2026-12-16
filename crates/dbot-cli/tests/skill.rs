use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;

struct Home(TempDir);

impl Home {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        for path in [".agents/skills", ".claude/skills", ".codex/skills"] {
            fs::create_dir_all(root.path().join(path)).unwrap();
        }
        Self(root)
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.0.path().join(relative)
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_dbot"));
        cmd.env("HOME", self.0.path())
            .env("XDG_DATA_HOME", self.path("data"))
            .env("HERDR_APP_HOME", self.path("herdr-app"))
            .env("PATH", self.path("bin"))
            .env_remove("PI_CONFIG_DIR")
            .env_remove("PI_CODING_AGENT_DIR")
            .env_remove("CODEX_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .args(["skill", "--json"]);
        cmd
    }

    fn run(&self, args: &[&str]) -> Value {
        let out = self.command().args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

fn all_status(report: &Value, expected: &str) {
    let targets = report["targets"].as_array().unwrap();
    for target in targets.iter().filter(|t| t["available"] == true) {
        assert_eq!(target["status"], expected, "{target}");
    }
}

fn files(root: &Path, dir: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            paths.extend(files(root, &path));
        } else {
            paths.push(path.strip_prefix(root).unwrap().to_owned());
        }
    }
    paths.sort_unstable();
    paths
}

#[test]
fn bundled_files_match_checkout_and_install_is_idempotent() {
    use std::os::unix::fs::MetadataExt;

    let home = Home::new();
    let bundle = home.path("data/dbot/skill");
    let reference = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skill");
    all_status(&home.run(&["status"]), "missing");
    all_status(&home.run(&["install"]), "installed");
    all_status(&home.run(&["status"]), "installed");
    let version = fs::read(bundle.join("VERSION")).unwrap();
    assert!(String::from_utf8_lossy(&version).starts_with(concat!(env!("CARGO_PKG_VERSION"), "+")));
    let expected = files(&reference, &reference);
    let mut installed = files(&bundle, &bundle);
    installed.retain(|p| p != Path::new("VERSION"));
    assert_eq!(installed, expected);
    for path in expected {
        assert_eq!(
            fs::read(bundle.join(&path)).unwrap(),
            fs::read(reference.join(path)).unwrap()
        );
    }
    let before = bundle.metadata().unwrap().ino();
    all_status(&home.run(&["install"]), "installed");
    assert_eq!(bundle.metadata().unwrap().ino(), before);
    assert!(home.path(".codex/skills/dbot").is_symlink());
    all_status(&home.run(&["uninstall"]), "missing");
    assert!(!bundle.exists());
    for p in [
        ".agents/skills/dbot",
        ".claude/skills/dbot",
        ".codex/skills/dbot",
    ] {
        assert!(!home.path(p).is_symlink());
    }
}

#[test]
fn bundled_integrations_match_checkout_when_herdr_is_absent() {
    let home = Home::new();
    let report = home.run(&["install"]);
    assert_eq!(report["integrations"][0]["reason"], "herdr not found");
    assert_eq!(report["integrations"][0]["status"], "skipped");
    assert_eq!(report["integrations"][1]["status"], "skipped");
    let root = home.path("data/dbot/integrations");
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../integrations");
    let reference = [
        "herdr-plugin/herdr-plugin.toml",
        "herdr-plugin/README.md",
        "herdr-app-mod/README.md",
        "herdr-app-mod/dbot/mod.json",
        "herdr-app-mod/dbot/main.js",
        "herdr-app-mod/dbot/placement.js",
    ];
    assert_eq!(files(&root, &root).len(), reference.len() + 1);
    for name in reference {
        assert_eq!(
            fs::read(root.join(name)).unwrap(),
            fs::read(checkout.join(name)).unwrap(),
            "{name}"
        );
    }
    home.run(&["uninstall"]);
    assert!(!root.exists());
}

#[test]
fn foreign_mod_is_preserved_until_forced_and_removed_only_after_ours_is_linked() {
    let home = Home::new();
    let module = home.path("herdr-app/mods/dbot");
    fs::create_dir_all(&module).unwrap();
    fs::write(module.join("user.js"), "foreign").unwrap();
    assert_eq!(
        home.run(&["install"])["integrations"][1]["status"],
        "conflict"
    );
    assert_eq!(
        home.run(&["uninstall"])["integrations"][1]["status"],
        "conflict"
    );
    let report = home.run(&["install", "--force"]);
    assert_eq!(report["integrations"][1]["status"], "installed");
    let backup = PathBuf::from(report["integrations"][1]["backup"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(backup.join("user.js")).unwrap(),
        "foreign"
    );
    assert_eq!(
        fs::read_link(&module).unwrap(),
        home.path("data/dbot/integrations/herdr-app-mod/dbot")
    );
    home.run(&["uninstall"]);
    assert!(!module.is_symlink());
    assert!(backup.join("user.js").exists());
}

#[test]
fn uninstall_preserves_a_manually_linked_mod_at_the_bundled_path() {
    let home = Home::new();
    home.run(&["install"]);
    let module = home.path("herdr-app/mods/dbot");
    fs::create_dir_all(module.parent().unwrap()).unwrap();
    symlink(
        home.path("data/dbot/integrations/herdr-app-mod/dbot"),
        &module,
    )
    .unwrap();
    assert_eq!(
        home.run(&["install"])["integrations"][1]["status"],
        "installed"
    );
    home.run(&["uninstall"]);
    assert!(module.join("mod.json").is_file());
}

#[test]
fn force_replaces_foreign_targets_without_touching_their_content() {
    let home = Home::new();
    let agents = home.path(".agents/skills/dbot");
    let claude = home.path(".claude/skills/dbot");
    let other = home.path("unrelated");
    fs::create_dir(&agents).unwrap();
    fs::write(agents.join("mine"), "keep this").unwrap();
    symlink(&other, &claude).unwrap();
    for action in ["install", "uninstall"] {
        let report = home.run(&[action]);
        for index in [0, 1] {
            assert_eq!(report["targets"][index]["status"], "conflict");
        }
    }
    assert_eq!(fs::read_link(&claude).unwrap(), other);
    assert_eq!(
        fs::read_to_string(agents.join("mine")).unwrap(),
        "keep this"
    );
    let replaced = home.run(&["install", "--force"]);
    all_status(&replaced, "installed");
    let targets = replaced["targets"].as_array().unwrap();
    let first = Path::new(targets[0]["backup"].as_str().unwrap());
    assert_eq!(fs::read_to_string(first.join("mine")).unwrap(), "keep this");
    assert_eq!(
        fs::read_link(targets[1]["backup"].as_str().unwrap()).unwrap(),
        other
    );
    all_status(&home.run(&["uninstall"]), "missing");
    assert!(first.is_dir());
}

#[test]
fn absent_skills_parent_is_skipped_but_unlinked_existing_parent_is_missing() {
    let home = Home::new();
    fs::remove_dir(home.path(".claude/skills")).unwrap();
    fs::remove_dir(home.path(".claude")).unwrap();
    for action in ["status", "install", "uninstall"] {
        let report = home.run(&[action]);
        let claude = &report["targets"][1];
        assert_eq!(claude["available"], false);
        assert_eq!(claude["status"], "skipped");
        assert_eq!(claude["reason"], "~/.claude not found");
        assert!(!home.path(".claude/skills").exists());
        if action != "install" {
            assert_eq!(report["targets"][0]["status"], "missing");
            assert!(report["targets"][0]["reason"].is_null());
        }
    }
}

#[test]
fn old_version_and_changed_content_are_updated_but_missing_parents_are_not_created() {
    let home = Home::new();
    fs::remove_dir(home.path(".claude/skills")).unwrap();
    fs::remove_dir(home.path(".claude")).unwrap();
    home.run(&["install"]);
    let bundle = home.path("data/dbot/skill");
    let version = fs::read(bundle.join("VERSION")).unwrap();
    fs::write(bundle.join("VERSION"), "0.0.9+0123456789abcdef\n").unwrap();
    let report = home.run(&["status"]);
    assert_eq!(report["targets"][0]["status"], "outdated");
    assert_eq!(report["targets"][1]["available"], false);
    home.run(&["install"]);
    assert_eq!(fs::read(bundle.join("VERSION")).unwrap(), version);
    fs::write(bundle.join("SKILL.md"), "modified").unwrap();
    assert_eq!(home.run(&["status"])["targets"][0]["status"], "outdated");
    assert_eq!(home.run(&["install"])["targets"][0]["status"], "installed");
    assert!(!home.path(".claude/skills").exists());
}

#[test]
fn installs_every_present_harness_and_preserves_foreign_commands() {
    let home = Home::new();
    for dir in [
        ".omp/agent",
        ".omp/profiles/review/agent",
        ".pi/agent",
        ".gemini",
    ] {
        fs::create_dir_all(home.path(dir)).unwrap();
    }
    let install = home.run(&["install"]);
    let rows = install["targets"].as_array().unwrap();
    assert_eq!(rows.len(), 15);
    let mut installed = Vec::new();
    for row in rows {
        if row["harness"] == "Cursor" {
            assert_eq!(row["status"], "skipped");
            assert_eq!(row["reason"], "~/.cursor not found");
            continue;
        }
        assert_eq!(row["status"], "installed", "{row}");
        let path = Path::new(row["path"].as_str().unwrap());
        if row["entry"] == "Skill" {
            assert_eq!(fs::read_link(path).unwrap(), home.path("data/dbot/skill"));
        } else if row["entry"] == "dbot-mode extension" {
            let text = fs::read_to_string(path).unwrap();
            assert_eq!(text.lines().next(), Some("// dbot managed extension"));
            let harness = if path.extension().unwrap() == "ts" {
                "omp"
            } else {
                "pi"
            };
            assert!(
                text.contains(&format!("const HARNESS = '{harness}'")),
                "{}",
                path.display()
            );
            assert!(!text.contains("@@HARNESS@@"));
        } else {
            let text = fs::read_to_string(path).unwrap();
            assert!(
                text.lines()
                    .any(|line| line == "<!-- dbot managed command -->")
            );
            assert!(text.contains(home.path("data/dbot/skill/SKILL.md").to_str().unwrap()));
            assert!(text.contains("$ARGUMENTS"));
        }
        installed.push((
            path,
            fs::symlink_metadata(path).unwrap().modified().unwrap(),
        ));
    }
    assert!(!home.path(".cursor").exists());
    assert_eq!(home.run(&["install"]), install);
    for &(path, mtime) in &installed {
        assert_eq!(
            fs::symlink_metadata(path).unwrap().modified().unwrap(),
            mtime
        );
    }

    let claude = home.path(".claude/commands/dbot.md");
    fs::write(&claude, "user's command").unwrap();
    let mode = home.path(".omp/agent/extensions/dbot-mode.ts");
    fs::write(&mode, "user's extension").unwrap();
    let report = home.run(&["install"]);
    assert_eq!(report["targets"][2]["status"], "conflict");
    assert_eq!(
        report["targets"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["status"] == "conflict")
            .count(),
        2
    );
    home.run(&["uninstall"]);
    assert_eq!(fs::read_to_string(&claude).unwrap(), "user's command");
    assert_eq!(fs::read_to_string(&mode).unwrap(), "user's extension");
    let forced = home.run(&["install", "--force"]);
    let row = &forced["targets"][2];
    assert_eq!(row["status"], "installed");
    let backup = row["backup"].as_str().unwrap();
    assert_eq!(fs::read_to_string(backup).unwrap(), "user's command");
    home.run(&["uninstall"]);
    assert_eq!(fs::read_to_string(backup).unwrap(), "user's command");
    for (path, _) in installed {
        assert!(fs::symlink_metadata(path).is_err(), "{}", path.display());
    }
}

#[test]
fn installs_into_omp_and_pi_config_overrides_without_creating_defaults() {
    let home = Home::new();
    for root in [
        "omp custom/agent",
        "omp custom/profiles/review/agent",
        "pi custom",
    ] {
        fs::create_dir_all(home.path(root)).unwrap();
    }
    let run = |action| {
        let result = home
            .command()
            .env("PI_CONFIG_DIR", home.path("omp custom"))
            .env("PI_CODING_AGENT_DIR", "~/pi custom")
            .arg(action)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    let entries = [
        "omp custom/agent/commands/dbot.md",
        "omp custom/profiles/review/agent/commands/dbot.md",
        "pi custom/skills/dbot/SKILL.md",
    ];
    run("install");
    for entry in entries {
        assert!(home.path(entry).is_file(), "{entry}");
    }
    run("uninstall");
    for entry in entries {
        assert!(!home.path(entry).exists(), "{entry}");
    }
    assert!(!home.path(".omp").exists());
    assert!(!home.path(".pi").exists());
}
