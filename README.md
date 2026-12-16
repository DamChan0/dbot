# Dbot

Dbot delegates coding tasks to omp, Claude Code, or Codex. Run a single task, run independent workers in parallel, or chat with a workspace lead in the desktop app and approve a mission before workers implement it.

```mermaid
flowchart LR
  Plan --> Review[Plan approval]
  Review -->|Reject| Plan
  Review -->|Approve| Recon --> Impl[Parallel implementation] --> QA
  QA -->|Pass| Done
  QA -->|Rework within limit| Impl
  QA -->|Limit reached| Blocked
```

Workers run in PTYs owned by Dbot by default. Set `backend = "herdr"` to host them in
herdr-core, or `backend = "orca"` for Orca terminal tabs.
Workers report only through `result.json` / `ask.json` in their task directory; the engine
never parses their terminal output.

### herdr backend

With `backend = "herdr"`, Dbot connects via `hc`, which starts a herdr-core server if
needed. Each worker is a terminal named `dbot-t<task id>` (the task's `id` in `dbot status --json`, which also
shows it as `terminal`), started with `hc connect` → `terminal.run` so the worker env
(`DBOT_*`, `PATH`) rides on top of the core's. Labels on every terminal:

| label | value |
| --- | --- |
| `dbot` | `1` |
| `dbot_mission` | mission id |
| `dbot_task` | task id |
| `dbot_role` | `planner`, `recon`, `impl`, `qa_verify`, `qa_review` |
| `dbot_round` | QA rework round |
| `dbot_slice` | slice index (impl only) |

Watch one with `hc attach dbot-t<id>` (ctrl+\ detaches), list them with
`hc ls --all --label dbot=1`. Finished terminals stay listed for `hc read` / `dbot tail`;
cancelling a mission kills and removes its terminals (`hc rm`). Liveness comes from one
`hc ls --all` per sweep (`live` = alive). Idle nudges use herdr's agent status there: an
agent shown `working` counts as active; otherwise its idle time runs from the last change of
its status or turn. A program herdr detects no agent in (status `null`) gets no idle
nudges, only `task_timeout_min`.

## Install

```sh
npx github:DamChan0/dbot
```

On Linux x86_64 with Node.js 20+, the installer downloads the matching public release and verifies its SHA-256. No GitHub login or `gh` is required. If GitHub's API is rate-limited, the installer tries the public asset URLs directly; `GITHUB_TOKEN` is optional for API requests.

By default the installer is skill/CLI-first: it puts `dbot` and `dbotd` in `~/.local/bin`, enables and starts `dbotd.service`, and installs the bundled skill and available Herdr integrations. It needs no sudo. The desktop app is opt-in: add `--gui` (`npx github:DamChan0/dbot --gui`) to also install `dbot-gui`, the **Dbot** launcher and its icon. Check with `dbot skill status` and `systemctl --user is-active dbotd`.

Use `npx github:DamChan0/dbot --uninstall` to remove the installed files (GUI files too, if present), service, skill, and owned links. State and configuration remain unless you add `--purge`, which also deletes Dbot's managed worktrees. Pass `--no-service` to skip systemd. `--no-gui` is still accepted as a no-op, since no desktop app is the default.

### Choosing what to install

On a terminal, `npx github:DamChan0/dbot`, `./scripts/install.sh` and `dbot skill install` ask what to install: the systemd service and, defaulting to No, the desktop app (installer scripts only), then a numbered checklist of the agent harnesses found on the machine (Claude Code, OMP, Codex, Pi, Gemini CLI, Cursor, shared `~/.agents/skills`; all preselected, absent ones greyed out) and options: Herdr integration, adding `dbot` to OMP's `skills.includeSkills` (the file is backed up first, only one list item is inserted, comments stay), and the default worker agent for `dbot run` (omp, or claude/codex when on `PATH`; written to `~/.config/dbot/config.toml` only if that file does not exist). Type numbers to toggle, press Enter for a summary, then confirm.

Agents, CI and scripts take every default without asking:

```sh
dbot skill install --yes                      # all defaults
dbot skill install --only claude,omp          # just these harnesses (herdr is a name too)
dbot skill install --skip cursor,herdr        # everything except these
dbot skill install --yes --no-omp-allowlist   # leave ~/.omp/agent/config.yml alone
npx github:DamChan0/dbot --yes                # installer without prompts (implied when not on a terminal)
```

`--json`, `--only`, `--skip`, `--no-omp-allowlist` and a non-terminal stdin or stdout also skip the picker. `dbot skill status` shows the OMP allowlist as its own row: `allowed`, `not listed` or `no allowlist`.

If the binary release is unavailable, npm builds from source. Use `--from-source` to require a build, or run `./scripts/install.sh` from a checkout. The default path needs only Rust 1.96+, Cargo, and a native toolchain; no desktop system packages. With `--gui` the installer also builds the desktop and prints the exact Debian/Ubuntu, Fedora, and Arch development packages it needs. The prebuilt desktop needs a Vulkan driver, `libvulkan1`, `libxkbcommon-x11-0`, and the XDG portal for its file chooser. Install the agents separately for real work.

Optional desktop app, prebuilt Linux x86_64: download `Dbot-<version>-x86_64.AppImage` from [Releases](https://github.com/DamChan0/dbot/releases), `chmod +x` it and run it to open the desktop app. `./Dbot-….AppImage dbot <args>` runs the CLI and `… dbotd` runs the engine. The system needs `libvulkan1` and `libxkbcommon-x11-0`. To build the AppImage yourself, run `scripts/build-appimage.sh`; it needs `appimagetool` on `PATH` or `APPIMAGETOOL=/path`.

To install only the bundled skill from the AppImage, open **에이전트 스킬** (tick the agents and options, then **설치**), or run `./Dbot-….AppImage dbot skill install`. For an extracted release tarball, run `./bin/dbot skill install`. The payload lives in `$XDG_DATA_HOME/dbot/skill` (default `~/.local/share/dbot/skill`). The installer creates the needed skill or command folders only for existing agent configurations.

| Agent | Install target | Invoke |
|---|---|---|
| Shared (OMP, Codex, Pi, and other shared-skill readers) | `~/.agents/skills/dbot` | Use the agent's skill picker |
| Claude Code | `~/.claude/skills/dbot`, `~/.claude/commands/dbot.md`, `~/.claude/commands/dbot-mode.md` | `/dbot <task>`, `/dbot-mode on\|off\|status` |
| OMP | Shared skill; `~/.omp/agent/commands/dbot.md`, `commands/dbot-mode.md`, `extensions/dbot-mode.ts` and the same in existing profile agent directories (`PI_CONFIG_DIR` supported) | `/dbot <task>`, `/dbot-mode on\|off\|status` or `/skill:dbot` |
| Codex | `~/.codex/skills/dbot` (`CODEX_HOME` supported) | Select `$dbot` |
| Pi | `$PI_CODING_AGENT_DIR/skills/dbot` (default `~/.pi/agent/skills/dbot`), `extensions/dbot-mode.js` | `/skill:dbot`, `/dbot-mode on\|off\|status` |
| Gemini CLI | `~/.gemini/skills/dbot` | Ask Gemini to use `dbot`; discover it with `/skills list` |
| Cursor | `~/.cursor/skills/dbot` | Select `dbot` in the Agent skill picker |

An absent agent configuration is reported as skipped. Foreign entries, including earlier checkout links and user-owned commands, remain untouched unless you confirm **덮어쓰기** or pass `--force`; replacement preserves a backup and reports its path.

If the skill storage directory itself contains unmanaged files, move it to a backup location before installing the skill files. Herdr setup still runs. `--force` replaces conflicting registrations and links; it does not discard unmanaged storage.

Skill install also links the Herdr `dbot.watch` plugin and, when its `mods` directory exists, the herdr-app `dbot` mod. Bundled files live in `$XDG_DATA_HOME/dbot/integrations`. The plugin opens the live board with `herdr plugin action invoke dbot.watch.status`; the app adds a mission panel. `dbot skill status` reports each separately. Missing Herdr installations are skipped; foreign plugins or mods are left alone without `--force`.

When developing the skill, rebuild `dbot` and run `target/release/dbot skill install` to refresh the installed copy. `dbot skill status` groups the versioned skill links and commands by agent. `dbot skill uninstall` removes only the managed entries and payloads.

### Dbot mode

`/dbot-mode on` (or `/dbot <task>`) marks an agent session as Dbot-routed, the way team-building marks a manager session. In OMP and Pi the installed extension keeps the state per session in `$XDG_STATE_HOME/dbot/sessions/<id>.json`, shows a `dbot mode` badge, tells the model each turn to delegate through `dbot`, and blocks `task`, `agent()` and workpool (shell, read and edit stay available). If team-building mode is also on, both badges show and the model asks you which router to use. The extension runs `dbot session attach|detach`, so the engine lists the session (harness, id, folder, active runs) in `dbot status`, `dbot watch`, the herdr app sidebar and the desktop app; a session whose process is gone, or that had no turn for three hours, is dropped on the next read. Missions and runs started from it carry its id (`DBOT_ORIGIN_SESSION`) as their origin. In Claude Code the command is prompt-only and blocks nothing. Dbot mode is independent of team-building and never touches its files.

## Quick start

```sh
dbot status
dbot usage
dbot run 'Review the parser tests; report findings without editing' --cwd "$PWD"
dbot mission create 'Fix the parser and verify the regression' --cwd "$PWD"
dbot-gui
```

`dbot remove <mission>…` moves finished missions (done, failed, cancelled) to history; `dbot history [--json]` lists them. Beyond `keep_finished` finished missions the oldest move there automatically.

[Agent skill](skill/SKILL.md) · [Desktop guide](docs/gui.md) · [Worked examples](docs/examples.md)

**Trust boundary:** workers run with tool approvals disabled. Instructions not to push, SSH, or deploy are not sandbox controls. Use a trusted folder or worktree and review the diff.

## File inbox and attachments

```sh
dbot send 0 "Review this screenshot" --file /tmp/screen.png
dbot send lead "slice b changes the API" --workspace w0
dbot send --broadcast 0 "main is red, hold commits"
dbot chat w0 "What does this show?" --file /tmp/screen.png --file /tmp/context.txt
```

Targets: a task id (any started, unfinished task), `lead` (the lead chat of `--workspace`,
else `$DBOT_WORKSPACE`, else the sending worker's workspace; it is queued like a chat message
and refused when the lead's queue is full), or `--broadcast MISSION` (every running task of
the mission except the sender). Workers get `dbot` on their `PATH`; run inside a worker
(`$DBOT_TASK` set), the message is marked `[from task <id> <role>]` (its JSON `from` says
the same), otherwise `[from user]`. `send` saves an inbox message, then notifies the
worker's terminal. `answer` still replies directly to an outstanding question.
Repeat `--file` up to 16 times: use absolute paths to regular files, not symlinks.
The daemon first tries a hard link, then copies if linking is unavailable. A hard-linked
attachment shares the original inode: do not edit the original in place if you want to
preserve what you sent.

- Worker inbox: `missions/<m>/tasks/<t>/inbox/` under `$XDG_STATE_HOME/dbot/`. Each
  `NNNN.json` records text and the names of files stored alongside it.
- Lead chat: `workspaces/<w>/files/` under the same state directory. Saved paths appear in
  `chat.jsonl` and in the lead's prompt. Codex also receives `-i` for each supported image.
  A custom `lead_cmd` instead receives a JSON array in `DBOT_LEAD_FILES` when files are attached.
- The desktop chat and worker inbox accept a file picker, drag-and-drop, and clipboard images.
  Pasted images are staged under `$XDG_RUNTIME_DIR/dbot/paste/` (state dir fallback).
  Worker `result.json` can list attachments in `files` (absolute paths or relative to the
  task dir). The desktop result tab shows image thumbnails and file buttons.

## Liveness

The daemon checks workers every 15 s while work is active. A mission worker whose process
or terminal is gone without `result.json` is retried once in a fresh session; a second crash
blocks the task with "worker exited without result.json". A worker silent for
`idle_nudge_min` gets one typed reminder to write its result; silent as long again, it is
stalled ("idle Nm") and `timeout_action` applies. `task_timeout_min` stays the absolute cap.
A task that stalls, crashes, fails or is blocked gets its last 40 output lines in
`tail.txt`; `dbot status` shows the reason and the end of that tail, and the retry's prompt
carries the reason. Tasks found running after a daemon restart are marked stalled, not
retried.

## Configuration

All keys are optional in `$XDG_CONFIG_HOME/dbot/config.toml` (default `~/.config/dbot/config.toml`). Invalid TOML, unknown keys, and unknown configured agents stop startup.

| Key | Default | Meaning |
| --- | --- | --- |
| `backend` | `"pty"` | Dbot-owned PTYs. Opt in to `"herdr"` or `"orca"` explicitly; `"auto"` is no longer accepted. |
| `max_workers` | `4` | Concurrent solo runs daemon-wide; slice limit per mission. |
| `max_total_workers` | `8` | Daemon-wide cap on running mission workers across all missions. Extra spawns queue and start as slots free, fewest-running mission first (ties by arrival), so one large mission cannot starve the rest. `max_workers` still limits slices per mission. |
| `max_rounds` | `3` | QA rework rounds before blocking. |
| `keep_finished` | `5` | Finished missions kept in the active list; older ones move to history (`dbot remove` moves one at once). |
| `history_limit` | `30` | History entries kept (`dbot history`); older ones are deleted with their `missions/<id>` directory. Ids are never reused. |
| `task_timeout_min` | `45` | Task timeout in minutes. |
| `timeout_action` | `"mark"` | Mark stalled, or set `"kill"` to stop and block. |
| `idle_nudge_min` | `10` | Silence before a mission-worker reminder, then stall after another interval (`0` disables). |
| `plan_approval` | `true` | Require plan approval before recon. |
| `impl_agent` | `"omp"` | Agent for roles other than QA review. Change it live with `dbot worker AGENT [--model M]`. |
| `impl_model` | Unset | Model for `impl_agent` (planner, recon, implementation, verification); unset = the agent's default. A solo run uses it only when it runs on `impl_agent`. |
| `review_agent` | `"codex"` | Agent for QA review. Change it live with `dbot reviewer AGENT [--model M]`. |
| `review_model` | Unset | Model for `review_agent`; unset = the agent's default. |
| `ring_bytes` | `65536` | PTY output bytes retained per session. |
| `lead_timeout_secs` | `600` | Kill the lead turn after this many seconds. |
| `lead_cmd` | Unset | Override the workspace lead; receives the chat message as its last argument. |
| `usage_cmd` | `["omp", "usage", "-j"]` | Command for provider usage JSON. |
| `[[fallbacks]]` | omp sonnet-5-5, claude, omp gpt-6.2-sol, codex | `agent`, `model`, `provider` candidates offered when a worker hits a usage limit (kept when under 90% used). Dbot blocks the task at once with `usage_limit` and the alternatives; run `dbot retry TASK --agent A --model M` to switch (a solo worker and the rest of the mission keep it; a mission's own `--review-agent` stays). `dbot mission create --agent A --model M` chooses up front. Nothing switches automatically. |
| `models_cmd` | `["omp", "models", "--json"]` | Command for the GUI's model list. |
| `routing.simple`, `routing.moderate`, `routing.complex` | Unset | Model per `--difficulty` (solo runs); explicit `--model` wins. |
| `agents.<name>.cmd` | Built-ins below; empty for a new agent | Worker argv; Dbot appends an instruction to read the task prompt. |
| `agents.<name>.oneshot_cmd` | Built-ins below; otherwise unset | Non-implementation roles use this argv if nonempty, otherwise use `cmd`. |

Model precedence, highest first: a mission's `--review-agent/--review-model` (review role only); a mission's `--agent/--model` or a `dbot retry --model` switch; `routing.*` by difficulty (solo runs, implementation roles); `impl_model` / `review_model` in the config.

`dbot reviewer` prints the current reviewer; `dbot reviewer AGENT [--model M]` writes `review_agent`/`review_model` to `config.toml` (other keys and comments are kept) and applies them to the running engine: the next review task of every mission uses them, running tasks and missions with their own `--review-agent` do not change. `dbot worker` and `dbot worker AGENT [--model M]` do the same for `impl_agent`/`impl_model`: the next planner, recon, impl and QA verify/UI task of every mission uses them, running tasks and missions with their own `--agent` do not change. `dbot status`, the Herdr mod and the GPUI settings panel show both (Worker and Reviewer rows); the last two have an agent picker and a model picker (the list from `models_cmd`) per row, and a change applies live and persists. `dbot models` prints that list.

A worker's `result.json` is parsed strictly, with one exception: `files_changed` may be a boolean (read as no files) or a string (read as one file) instead of a list; every other deviation still fails the task as `bad result.json`.

Built-in worker commands are slim, so each worker starts with a small context: `omp --auto-approve --no-context-files --no-skills --no-rules --no-extensions`, `claude --dangerously-skip-permissions --setting-sources project,local --strict-mcp-config --disable-slash-commands`, and `codex --dangerously-bypass-approvals-and-sandbox -c project_doc_max_bytes=0` (`oneshot_cmd` for codex: `codex exec … --skip-git-repo-check -c project_doc_max_bytes=0`; the others have none). Setting `agents.<name>.cmd` replaces these, so the worker is no longer slim.

### Slim worker and opt-ins

In one coding task, slim defaults reduced first-request input from 23,745 to 12,900 tokens with omp and from 81,399 to 22,186 with Claude Code. Results vary by configuration. To enable specific MCP servers or skills, repeat `--mcp` or `--skill` on `dbot run` or `dbot mission create`:

```sh
dbot run 'Query the board with hermes' --mcp hermes --skill dbot
```

Names are looked up in the harness's own config: omp in `~/.omp/agent/mcp.json` and `~/.claude.json`, claude in `~/.claude.json`, codex in `~/.codex/config.toml`; skills in `~/.omp/agent/skills`, `~/.agents/skills`, `~/.claude/skills` (omp), `~/.claude/skills` (claude), `~/.codex/skills`, `~/.agents/skills` (codex). An unknown name is refused when the run or mission is submitted, not ignored. A full mission checks every role's agent, so pin one with `--agent` when the name exists for only one harness. The opt-ins are stored with the run or mission and survive a daemon restart.

- **omp** has no MCP flag, so each task gets a private copy of `~/.omp/agent` (symlinks, plus an `mcp.json` that enables only the named servers) through `PI_CODING_AGENT_DIR`. Skills use `--skills=NAME,…`.
- **claude** gets `--mcp-config` with only the named servers (`--strict-mcp-config` stays) and a per-task `--plugin-dir` holding the named skills; the skill appears as `dbot-skills:NAME`.
- **codex** turns off every other configured server with `-c mcp_servers.X.enabled=false`. The slim launch does not strip its skills, so `--skill` is only validated.

## Troubleshooting

- **Installer refused to run as root:** run it as your regular desktop user, without `sudo`. For the AppImage, run `chmod +x ./Dbot-<version>-x86_64.AppImage` then `./Dbot-<version>-x86_64.AppImage dbot skill install`. Neither command needs `sudo`. An agent whose skills folder does not exist shows `skipped`; an existing skills folder without a Dbot link shows `missing`.
- **`omp` or `hc` not found in service PATH:** launch the installer from a shell that finds the command. It records the directories of `omp`, `claude`, `codex`, and `hc` in the service PATH.
- **Socket missing:** check `systemctl --user status dbotd` and `journalctl --user -u dbotd`. Socket: `$XDG_RUNTIME_DIR/dbot.sock`, falling back to `$XDG_STATE_HOME/dbot/dbot.sock` (default `~/.local/state/dbot/dbot.sock`). GUI and daemon must use the same environment.
- **429 / rate limit:** check `dbot usage`; in desktop session settings choose a model with headroom. The change applies to new worker sessions, not existing named workers.
- **Explicit Herdr or Orca backend unavailable:** remove `backend` or set `backend = "pty"` to use Dbot's own engine. For Orca, register the working folder in an Orca workspace.

## Performance

Run `./scripts/perf-check.sh` with installed binaries (or set `DBOT_BIN` to their directory). It uses Linux `/proc`, `python3`, `xvfb-run`, `xwininfo`, `jq`, and a software Vulkan ICD (Mesa lavapipe) to test an isolated fake engine and GUI. `./scripts/perf-check.sh --gpui` uses the live systemd engine and a DRI3-capable X11 session; leave the desktop alone while it samples. CPU is a percentage of one core. GUI memory sums the client and its descendants, excluding the independently running daemon.

`./scripts/bench-parallel.sh a [N...]` measures engine overhead with fake workers (N concurrent solo runs, default 1 4 8 16); `b [N]` runs N real omp tasks at once with `$BENCH_MODEL`; `all` runs both. Output is a markdown table.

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

### Scheduling and fast paths

- **Global cap:** every mission-worker spawn passes one gate (`max_total_workers`). A freed slot goes to the queued task whose mission has the fewest running workers; a retry or a finished task drops its queued entry.
- **Dependency-triggered start:** an Impl slice starts as soon as its dependencies finish, up to `max_workers` per mission; it does not wait for sibling slices.

## State and data

- `$XDG_STATE_HOME/dbot/missions/<m>/events.jsonl`: event log, one JSON object per line with
  `ts` (unix ms); the daemon replays it on start.
- `$XDG_STATE_HOME/dbot/missions/<m>/tasks/<t>/`: `prompt.md`, `result.json`, `ask.json`.
  An unparseable result is moved to `result.bad.json` and the worker is asked to rewrite it
  (twice, then the task fails). An answered question becomes `ask.answered.json`.
  `tail.txt` holds the worker's last output when the task stalled, crashed or ended badly.
- `$XDG_RUNTIME_DIR/dbot.sock` (mode 0600): line-delimited JSON API used by the CLI. Without
  `XDG_RUNTIME_DIR` it is `$XDG_STATE_HOME/dbot/dbot.sock` (state dir 0700). SIGTERM/SIGINT
  remove it.
- `$XDG_STATE_HOME/dbot/workspaces/<w>/`: `workspace.json`, `chat.jsonl` (`ts`, `role`, `text`,
  `mission?`), `lead/` (the lead's session, `brief.md`, `stderr.log`).
- `$XDG_DATA_HOME/dbot/worktrees/<w>-<branch>/`: worktrees made by `ws create --branch`.
