# Dbot

Dbot delegates coding tasks to omp, Claude Code, or Codex. Run a single task, run independent workers in parallel, or chat with a workspace lead in the desktop app and approve a mission before workers implement it. The daemon uses Orca tabs when available and PTYs otherwise.

```mermaid
flowchart LR
  Plan --> Review[Plan approval]
  Review -->|Reject| Plan
  Review -->|Approve| Recon --> Impl[Parallel implementation] --> QA
  QA -->|Pass| Done
  QA -->|Rework within limit| Impl
  QA -->|Limit reached| Blocked
```

## Install

```sh
./scripts/install.sh
```

Linux; the installer itself needs no sudo. Requires Rust 1.96 or newer, Cargo, and a native build toolchain. The desktop build also needs `pkg-config`, Vulkan, XKB (including `xkbcommon-x11`), Wayland, X11, and XCB development packages; the installer prints package commands for Debian/Ubuntu, Fedora, and Arch when any are missing. The desktop needs a Vulkan driver and uses the desktop file chooser through the XDG portal. Agent executables are separate prerequisites for real work.

The script puts `dbot`, `dbotd`, and the native GPUI `dbot-gui` in `~/.local/bin`, installs the **Dbot** launcher, and enables `dbotd.service` under systemd user services. It also installs the skill bundled in `dbot`; there is no checkout to keep for the skill itself.

Run `./scripts/install.sh --uninstall` to remove the installed files, bundled skill, and its links. Other state, configuration, and data are retained unless you also pass `--purge`. Purging deletes Dbot's managed worktrees along with its state and settings. Use `--no-gui` for CLI only or `--no-service` when systemd is not available.

Prebuilt Linux x86_64: download `Dbot-<version>-x86_64.AppImage` from [Releases](https://github.com/DamChan0/dbot/releases), `chmod +x` it and run it to open the desktop app. `./Dbot-….AppImage dbot <args>` runs the CLI and `… dbotd` runs the engine. The system needs `libvulkan1` and `libxkbcommon-x11-0`. To build the AppImage yourself, run `scripts/build-appimage.sh`; it needs `appimagetool` on `PATH` or `APPIMAGETOOL=/path`.

To install the bundled skill from the AppImage, open **에이전트 스킬 → 설치**, or run `./Dbot-….AppImage dbot skill install`. For a release tarball, run `./dbot skill install`. The skill lives in `$XDG_DATA_HOME/dbot/skill` (default `~/.local/share/dbot/skill`); links are added to existing `~/.agents/skills` (omp and [Codex](https://developers.openai.com/codex/skills)) and `~/.claude/skills`. Foreign entries, including earlier checkout links, are reported as conflicts and left untouched unless you confirm **덮어쓰기** or pass `--force`; replacement preserves a backup and reports its path.

If the skill storage directory itself contains unmanaged files, move it to a backup location before installing. `--force` only replaces conflicting agent links or directories; it does not discard unmanaged storage.

When developing the skill, rebuild `dbot` and run `target/release/dbot skill install` to refresh the installed copy. `dbot skill status` shows the version and links, and `dbot skill uninstall` removes the managed copy and links.

## Quick start

```sh
dbot status
dbot usage
dbot run 'Review the parser tests; report findings without editing' --cwd "$PWD"
dbot mission create 'Fix the parser and verify the regression' --cwd "$PWD"
dbot-gui
```

[Agent skill](skill/SKILL.md) · [Desktop guide](docs/gui.md) · [Worked examples](docs/examples.md)

**Trust boundary:** workers run with tool approvals disabled. Instructions not to push, SSH, or deploy are not sandbox controls. Use a trusted folder or worktree and review the diff.

## Configuration

All keys are optional in `$XDG_CONFIG_HOME/dbot/config.toml` (default `~/.config/dbot/config.toml`). Invalid TOML, unknown keys, and unknown configured agents stop startup.

| Key | Default | Meaning |
| --- | --- | --- |
| `backend` | `"auto"` | Orca when running, otherwise `pty`; set `"pty"` or `"orca"` explicitly. |
| `max_workers` | `4` | Concurrent solo runs daemon-wide; slice limit per mission. |
| `max_rounds` | `3` | QA rework rounds before blocking. |
| `task_timeout_min` | `45` | Task timeout in minutes. |
| `timeout_action` | `"mark"` | Mark stalled, or set `"kill"` to stop and block. |
| `plan_approval` | `true` | Require plan approval before recon. |
| `impl_agent` | `"omp"` | Agent for roles other than QA review. |
| `review_agent` | `"codex"` | Agent for QA review. |
| `ring_bytes` | `65536` | PTY output bytes retained per session. |
| `lead_timeout_secs` | `600` | Kill the lead turn after this many seconds. |
| `lead_cmd` | Unset | Override the workspace lead; receives the chat message as its last argument. |
| `usage_cmd` | `["omp", "usage", "-j"]` | Command for provider usage JSON. |
| `models_cmd` | `["omp", "models", "--json"]` | Command for the GUI's model list. |
| `routing.simple`, `routing.moderate`, `routing.complex` | Unset | Model per `--difficulty`; explicit `--model` wins. |
| `agents.<name>.cmd` | Built-ins below; empty for a new agent | Worker argv; Dbot appends an instruction to read the task prompt. |
| `agents.<name>.oneshot_cmd` | Built-ins below; otherwise unset | Non-implementation roles use this argv if nonempty, otherwise use `cmd`. |

Built-in worker commands: `omp --auto-approve`, `claude --dangerously-skip-permissions`, `codex --dangerously-bypass-approvals-and-sandbox`, and `sh <checkout>/scripts/fake-worker.sh` (`fake`). Codex's `oneshot_cmd` is `codex exec --dangerously-bypass-approvals-and-sandbox --skip-git-repo-check`; the others have no override.

## Troubleshooting

- **`omp` not found in service PATH:** launch the installer from a shell where `command -v omp` works. The installer records the directories of `omp`, `claude`, and `codex` in the service PATH.
- **Socket missing:** check `systemctl --user status dbotd` and `journalctl --user -u dbotd`. Socket: `$XDG_RUNTIME_DIR/dbot.sock`, falling back to `$XDG_STATE_HOME/dbot/dbot.sock` (default `~/.local/state/dbot/dbot.sock`). GUI and daemon must use the same environment.
- **429 / rate limit:** check `dbot usage`; in desktop session settings choose a model with headroom. The change applies to new worker sessions, not existing named workers.
- **Orca not running:** `backend = "auto"` falls back to PTY; use `backend = "pty"` if you do not want Orca. When using Orca, register the working folder in an Orca workspace.

## Performance

Run `./scripts/perf-check.sh` with installed binaries (or set `DBOT_BIN` to their directory). It uses Linux `/proc`, `python3`, `xvfb-run`, `xwininfo`, `jq`, and a software Vulkan ICD (Mesa lavapipe) to test an isolated fake engine and GUI. `./scripts/perf-check.sh --gpui` uses the live systemd engine and a DRI3-capable X11 session; leave the desktop alone while it samples. CPU is a percentage of one core. GUI memory sums the client and its descendants, excluding the independently running daemon.

Local X11 measurements with the real daemon (focused / unfocused):

| Desktop | PSS (MiB) | RSS (MiB) | Idle CPU | CPU sample |
| --- | ---: | ---: | ---: | ---: |
| GPUI | 94.83 / 94.83 | 107.87 / 107.87 | 0.73% / 0.67% | 30 s |
| Former Tauri | 233.42 / 260.73 | 435.43 / 434.99 | 0.00% / 0.10% | 10 s |

| Scenario | Budget |
| --- | --- |
| Idle daemon | PSS ≤ 6 MiB; CPU ≤ 1 tick per 10 s. No idle work or background usage refresh. |
| Four fake workers, three wait clients, GUI subscribed | Daemon PSS ≤ 10 MiB; CPU ≤ 2% over 30 s with `DBOT_FAKE_DELAY=30`. |
| Blocked `dbot wait` client | No polling; CPU ≤ 1 tick per 10 s. |
| Idle GUI, focused or unfocused | Live GPUI gate: PSS ≤ 100 MiB after 60 s; CPU ≤ 1% over 30 s. Automatic usage refresh no more than every 120 s, only while its panel is visible on the active window. |
| Event fan-out | One shared `Rc<str>` payload per broadcast, no per-subscriber payload copy. |
