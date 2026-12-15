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

    fn run(&self, args: &[&str]) -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_dbot"))
            .env("HOME", self.0.path())
            .env("XDG_DATA_HOME", self.path("data"))
            .args(["skill", "--json"])
            .args(args)
            .output()
            .unwrap();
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
    assert_eq!(targets.len(), 2);
    for target in targets {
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
    assert!(!home.path(".codex/skills/dbot").exists());
    all_status(&home.run(&["uninstall"]), "missing");
    assert!(!bundle.exists());
    for p in [".agents/skills/dbot", ".claude/skills/dbot"] {
        assert!(!home.path(p).is_symlink());
    }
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
    all_status(&home.run(&["install"]), "conflict");
    all_status(&home.run(&["uninstall"]), "conflict");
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
fn old_version_and_changed_content_are_updated_but_missing_parents_are_not_created() {
    let home = Home::new();
    fs::remove_dir(home.path(".claude/skills")).unwrap();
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
