use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use super::{Action, Status, Target, install_tree, optional, payload, remove_tree, version};

const PLUGIN: &str = "dbot.watch";
const PLUGIN_DIR: &str = "herdr-plugin";
const MOD_DIR: &str = "herdr-app-mod/dbot";
const FILES: &[(&str, &str)] = &[
    (
        "herdr-plugin/herdr-plugin.toml",
        include_str!("../../../../integrations/herdr-plugin/herdr-plugin.toml"),
    ),
    (
        "herdr-plugin/README.md",
        include_str!("../../../../integrations/herdr-plugin/README.md"),
    ),
    (
        "herdr-app-mod/README.md",
        include_str!("../../../../integrations/herdr-app-mod/README.md"),
    ),
    (
        "herdr-app-mod/dbot/mod.json",
        include_str!("../../../../integrations/herdr-app-mod/dbot/mod.json"),
    ),
    (
        "herdr-app-mod/dbot/main.js",
        include_str!("../../../../integrations/herdr-app-mod/dbot/main.js"),
    ),
    (
        "herdr-app-mod/dbot/placement.js",
        include_str!("../../../../integrations/herdr-app-mod/dbot/placement.js"),
    ),
];

pub(super) struct Herdr {
    root: PathBuf,
    app_mod: Target,
    plugin_backup: Option<PathBuf>,
}

impl Herdr {
    pub(super) fn new(data: &Path, home: &Path) -> Self {
        let app_home = std::env::var_os("HERDR_APP_HOME")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config/herdr-app"));
        Self {
            root: data.join("integrations"),
            app_mod: Target {
                id: "herdr_mod",
                path: app_home.join("mods/dbot"),
                backup: None,
            },
            plugin_backup: None,
        }
    }

    /// herdr is installed, or its desktop app has a mods directory.
    pub(super) fn detected(&self) -> bool {
        super::on_path("herdr") || self.app_mod.parent().is_dir()
    }

    pub(super) fn apply(&mut self, action: Action) -> io::Result<(Value, bool)> {
        let plugin = self.root.join(PLUGIN_DIR);
        let module = self.root.join(MOD_DIR);
        let mut registered = Registry::read()?;
        let tag = version(FILES);
        let storage = payload(&self.root, &tag, FILES)?.0;
        let registered_here = registered.points_to(&plugin);
        let registration = self.root.join("PLUGIN_LINKED");
        let mod_registration = self.root.join("MOD_LINKED");
        match action {
            Action::Status => {}
            Action::Install { force } => {
                if storage == Status::Conflict {
                    return Err(io::Error::other(format!(
                        "not a managed Herdr integration directory: {}",
                        self.root.display()
                    )));
                }
                if storage != Status::Installed {
                    install_tree(
                        &self.root,
                        &tag,
                        FILES,
                        storage == Status::Outdated,
                        |stage| {
                            for (marker, name) in [
                                (&registration, "PLUGIN_LINKED"),
                                (&mod_registration, "MOD_LINKED"),
                            ] {
                                if let Some(bytes) = optional(fs::read(marker))? {
                                    fs::write(stage.join(name), bytes)?;
                                }
                            }
                            Ok(())
                        },
                    )?;
                }
                if registered.available && !registered_here && (force || registered.entry.is_none())
                {
                    if let Some(entry) = &registered.entry {
                        let stage = tempfile::Builder::new()
                            .prefix("dbot-herdr-backup-")
                            .tempdir_in(self.root.parent().expect("integrations inside data"))?;
                        fs::write(
                            stage.path().join("plugin.json"),
                            serde_json::to_vec_pretty(entry)?,
                        )?;
                        self.plugin_backup = Some(stage.keep().join("plugin.json"));
                    }
                    run_herdr(Command::new("herdr").args(["plugin", "link"]).arg(&plugin))?;
                    fs::write(&registration, [])?;
                    registered = Registry::read()?;
                }
                if self.app_mod.install(&module, force)? {
                    fs::write(
                        &mod_registration,
                        self.app_mod.path.as_os_str().as_encoded_bytes(),
                    )?;
                }
            }
            Action::Uninstall => {
                if !matches!(storage, Status::Missing | Status::Conflict) {
                    if registered_here && registration.is_file() {
                        // `unlink` requires a running server in Herdr 0.9.5; `uninstall` also
                        // handles local registrations offline. Only touch the owned local entry.
                        run_herdr(Command::new("herdr").args(["plugin", "uninstall", PLUGIN]))?;
                        registered = Registry::read()?;
                        fs::remove_file(&registration)?;
                    }
                    let mod_linked = self.app_mod.points_to(&module)? == Some(true);
                    let mod_owner = optional(fs::read(&mod_registration))?;
                    let mod_path = self.app_mod.path.as_os_str().as_encoded_bytes();
                    let mod_owned = mod_owner.as_deref() == Some(mod_path);
                    if mod_linked && mod_owned {
                        fs::remove_file(&self.app_mod.path)?;
                    }
                    let plugin_needed = registered.points_to(&plugin)
                        || (!registered.available && registration.is_file());
                    if !plugin_needed
                        && (!mod_linked || mod_owned)
                        && mod_owner.as_deref().is_none_or(|owner| owner == mod_path)
                    {
                        remove_tree(&self.root)?;
                    }
                }
            }
        }
        let stored = payload(&self.root, &tag, FILES)?.0;
        let plugin_status = if !registered.available {
            Status::Skipped
        } else if registered.entry.is_none() {
            Status::Missing
        } else if registered.points_to(&plugin) && stored != Status::Conflict {
            Status::Installed
        } else {
            Status::Conflict
        };
        let mod_available = self.app_mod.parent().is_dir();
        let mod_status = if !mod_available {
            Status::Skipped
        } else {
            match self.app_mod.points_to(&module)? {
                Some(true) if stored != Status::Conflict => Status::Installed,
                Some(_) => Status::Conflict,
                None => Status::Missing,
            }
        };
        let rows = json!([
            {
                "id": "herdr_plugin", "path": plugin, "status": plugin_status.name(),
                "available": registered.available, "backup": self.plugin_backup,
                "reason": (!registered.available).then_some("herdr not found"),
            },
            {
                "id": "herdr_mod", "path": self.app_mod.path, "status": mod_status.name(),
                "available": mod_available, "backup": self.app_mod.backup,
                "reason": (!mod_available).then_some("herdr-app mods directory not found"),
            }
        ]);
        Ok((rows, stored == Status::Outdated))
    }
}

struct Registry {
    available: bool,
    entry: Option<Value>,
}

impl Registry {
    fn read() -> io::Result<Self> {
        let Some(out) = optional(
            Command::new("herdr")
                .args(["plugin", "list", "--plugin", PLUGIN, "--json"])
                .stdin(Stdio::null())
                .output(),
        )?
        else {
            return Ok(Self {
                available: false,
                entry: None,
            });
        };
        let value = result(out)?;
        let plugins = value
            .pointer("/result/plugins")
            .and_then(Value::as_array)
            .ok_or_else(|| io::Error::other("herdr plugin list returned no plugins array"))?;
        let entry = plugins.iter().find(|p| p["plugin_id"] == PLUGIN).cloned();
        Ok(Self {
            available: true,
            entry,
        })
    }

    fn points_to(&self, dir: &Path) -> bool {
        self.entry.as_ref().is_some_and(|entry| {
            entry["source"]["kind"] == "local"
                && entry["plugin_root"].as_str().is_some_and(|path| {
                    Path::new(path) == dir || dir.canonicalize().is_ok_and(|p| p == Path::new(path))
                })
        })
    }
}

fn result(out: std::process::Output) -> io::Result<Value> {
    let parsed = serde_json::from_slice::<Value>(&out.stdout);
    if out.status.success() {
        return parsed.map_err(io::Error::other);
    }
    let detail = parsed
        .as_ref()
        .ok()
        .and_then(|v| v.pointer("/error/message"))
        .and_then(Value::as_str)
        .unwrap_or_else(|| std::str::from_utf8(&out.stderr).unwrap_or("").trim());
    Err(io::Error::other(format!("herdr: {} {detail}", out.status)))
}

fn run_herdr(cmd: &mut Command) -> io::Result<()> {
    let out = cmd.stdin(Stdio::null()).output()?;
    if !out.status.success() {
        result(out)?;
    }
    Ok(())
}
