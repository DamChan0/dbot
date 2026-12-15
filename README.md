# dbot

A small Rust daemon that runs a coding *mission* with a team of agent CLIs (omp, claude, codex):

```
Plan → PlanReview (you approve) → Recon → Impl (parallel slices) → QA → Done
                                           ↑______ QA failed (max_rounds) ___|
```

Workers run in herdr-core terminals when its server is up, else in Orca terminal tabs when
Orca is running (either way you watch them live), otherwise in PTYs owned by the daemon.
Workers report only through `result.json` / `ask.json` in their task directory; the engine
never parses their terminal output.

### herdr backend

`backend = "auto"` tries herdr → Orca → PTY: herdr when `$HC_SOCKET` (or
`$XDG_RUNTIME_DIR/herdr-core/default.sock`) exists and `hc ls` answers within 2 s (dbot
never starts a herdr-core server itself; `backend = "herdr"` does via `hc`). Each worker
is a terminal named `dbot-t<task id>` (the task's `id` in `dbot status --json`, which also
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

## Build

```sh
cargo build --release
# binaries: target/release/dbot (CLI + daemon) and target/release/dbotd (daemon only)
```

## Run a mission with the fake worker

The fake worker (`scripts/fake-worker.sh`) plans two slices, writes `a.txt`/`b.txt`, and fails QA
once so you see a rework round. No agent CLI or API key needed.

```sh
target/release/dbot daemon --fake          # terminal 1 (foreground, logs to stderr)

mkdir -p /tmp/dbot-demo
target/release/dbot mission create "write a.txt and b.txt" --cwd /tmp/dbot-demo
target/release/dbot status                 # wait for [plan_review ...]
target/release/dbot approve 0
target/release/dbot status                 # recon → impl → qa → impl (round 1) → qa → done
```

`DBOT_FAKE_DELAY` (seconds per task, default 1) and `DBOT_FAKE_QA_FAILS` (QA rounds that fail,
default 1) set in the daemon's environment change the script's behaviour. Instead of `--fake`
you can put `impl_agent = "fake"` and `review_agent = "fake"` in the config. `--fake` also
replaces the workspace lead (see below).

## Run with real workers

```sh
target/release/dbot daemon                 # or let any dbot command start it in the background
target/release/dbot mission create "add a --verbose flag to the CLI" --cwd ~/project/foo
target/release/dbot status                 # during plan_review it lists the slices
target/release/dbot approve 0              # after reading the plan
target/release/dbot reject 0 "split the parser into its own slice"   # replan with a reason
target/release/dbot answer <task> "use clap"   # when a worker asks a question
target/release/dbot retry <task>          # run a failed/blocked/stalled task again
target/release/dbot tail <session>         # recent output of a PTY worker
target/release/dbot cancel 0
```

`dbot status --json` prints the full snapshot. A daemon started by the CLI logs to
`$XDG_STATE_HOME/dbot/dbotd.log` and runs in `/`. `--cwd` must be an existing directory.

- `answer` types the text into the worker's terminal and needs a pending question; `--force`
  sends it anyway (e.g. to get past an agent's own dialog).
- `retry` on a blocked mission resumes it: every failed or blocked task of that phase runs
  again. A task still running is stopped first.
- `cancel` and `timeout_action = "kill"` send SIGTERM to the worker's process group and SIGKILL
  3 s later. A process that starts its own session (`setsid`, daemons) escapes this.
- A mission that becomes blocked stops its remaining workers. PTY sessions of finished
  planner/recon/QA tasks are stopped right away; their output stays for `dbot tail` until the
  mission is done. Orca tabs and herdr terminals of finished work stay open.
- Orca/herdr: if the agent in an impl terminal has exited, a QA rework round starts a new one
  with the previous attempt's summary and the QA findings in its prompt. `dbot tail` is not
  available on Orca (read the tab); on herdr it prints `hc read`. An Orca spawn fails unless
  `--cwd` is inside a workspace Orca knows (`orca-ide repo add --path <dir>`); use
  `backend = "pty"` otherwise.
- `--isolate` (a worktree per mission) is not supported (미지원) and is refused.

**Risk:** real workers run with tool approval turned off (`omp --auto-approve`,
`claude --dangerously-skip-permissions`, `codex --dangerously-bypass-approvals-and-sandbox`), so
they edit files and run commands in `--cwd` without asking. The prompt forbids push, deploy,
ssh, scp and rsync, but nothing enforces it: use a repo you can reset, and review the diff.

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
worker's PTY or Orca session. `answer` still replies directly to an outstanding question.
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
- Fake daemon: set `DBOT_FAKE_WAIT_INBOX=1` to make the fake planner wait for one inbox
  message and copy its attachments to its working directory (requires `jq`).
  `DBOT_FAKE_MODE=crash` exits without a result; `silent` prints nothing and never finishes.

## Liveness

The daemon checks running workers every 15 s. A worker whose process (PTY) or terminal
(Orca) is gone without `result.json` is retried once in a fresh session; a second crash
blocks the task with "worker exited without result.json". A worker silent for
`idle_nudge_min` gets one typed reminder to write its result; silent as long again, it is
stalled ("idle Nm") and `timeout_action` applies. `task_timeout_min` stays the absolute cap.
A task that stalls, crashes, fails or is blocked gets its last 40 output lines in
`tail.txt`; `dbot status` shows the reason and the end of that tail, and the retry's prompt
carries the reason. Tasks found running after a daemon restart are marked stalled, not
retried.

## Workspaces and the lead

A workspace is a folder (or a git worktree), notes for the agents, context files and a *lead*
(BOT): an agent conversation you chat with. The lead turns a message into a mission by running
`dbot mission create ... --workspace <id>` itself; the workers of that workspace get the notes
and the context files in their prompt (`## Context`).

```sh
dbot ws create demo --cwd ~/project/foo --notes "tabs, no new deps" --context ~/project/foo/DESIGN.md
dbot ws create feat --cwd ~/project/foo --branch feat/x    # git worktree add <data>/dbot/worktrees/w1-feat-x -b feat/x
dbot ws list
dbot chat w0 "a.txt 만들어줘"       # prints the lead's reply and the mission events it caused
dbot mission create "..." --workspace w0   # or DBOT_WORKSPACE=w0; --cwd defaults to the workspace's
dbot ws rm w0                              # refused while a mission of it is running
dbot usage [--refresh]                     # `omp usage -j`, cached 2 min in the daemon
```

- One turn at a time per workspace; further messages queue (8 at most, then refused with an
  error). `chat_stop` kills the running turn (the queue goes on). A turn that runs longer than
  `lead_timeout_secs` (600) is killed with its process group. A reply is cut at 256 KiB.
- Every chat line is appended to `workspaces/<w>/chat.jsonl` (role `user`, `lead` or `system`);
  the daemon keeps no history in memory. `system` lines report the missions of the workspace,
  e.g. `mission m3: 계획 승인 대기`.
- `ws rm` deletes the workspace record and chat, never the folder or worktree. `--branch`
  needs a git repository; git's own error comes back verbatim. The worktree is created before
  the workspace exists, and the workspace's folder becomes the worktree (`repo` keeps the original).
- The lead runs the `dbot` that started the daemon (its directory goes first in `PATH`).

Lead command per agent (checked against each CLI's `--help` and, for omp, a real two-turn run),
all in the workspace folder, message last, one turn per message:

| agent | command | conversation |
|---|---|---|
| `omp` (default) | `omp -p --auto-approve --session-dir <ws>/lead [-c] --append-system-prompt <ws>/lead/brief.md -- "<msg>"` | `-c` continues the session in `lead/` once its `*.jsonl` exists; `brief.md` is rewritten every turn |
| `claude` | `claude -p --dangerously-skip-permissions --session-id <uuid> \| --resume <uuid> -- "<brief + msg>"` | uuid kept in `lead/claude.id` after the first successful turn; the brief goes into the message because claude freezes the system prompt at the first request |
| `codex` | `codex exec --dangerously-bypass-approvals-and-sandbox --skip-git-repo-check -- "<brief + last 20 chat lines + msg>"` | none: `codex exec resume --last` takes the newest session of the folder, which the workers' codex runs share, so every turn starts fresh and gets the recent chat |

Set `lead_agent` per workspace (`--lead claude`). `DBOT_FAKE_LEAD=1` in the daemon's
environment (or `dbot daemon --fake`) swaps the real lead for `scripts/fake-lead.sh`, which
creates a mission from the message (or approves one for `승인 N`) and answers in Korean.

### Model and effort

A workspace can name a model and a reasoning effort (`auto`, `low`, `medium`, `high`); both
default to whatever the CLI itself would pick. Set them in the app's session sheet, with
`dbot ws create ... --model opus --effort high`, or over IPC (`ws_update` with `model` /
`effort`; `"model": ""` clears it). They are added to the lead's command before `--` and
appended to the command of the workers of that workspace's missions:

| CLI | model | effort |
|---|---|---|
| `omp` | `--model <m>` | `--thinking <e>` |
| `claude` | `--model <m>` | `--effort <e>` |
| `codex` | `-m <m>` | `-c model_reasoning_effort="<e>"` |

- The lead gets them on its next turn.
- Workers: the CLI is the first word of the agent's command. Model names belong to one CLI,
  so the model is passed only to workers running the same CLI as the workspace's lead; the
  effort goes to all three. Other commands (`fake`, your own agents) are left alone.
- A worker session that is already running keeps its model; the change applies to sessions
  started afterwards.
- The model is free text (at most 100 bytes, no spaces, not starting with `-`); a wrong name
  shows up as the CLI's own error when it runs.
- A `--model` in `[agents.x] cmd` is not removed: with a workspace model both are passed.

## Configuration

`~/.config/dbot/config.toml` (all keys optional). A file that does not parse, an unknown key or
an unknown agent stops the daemon with the line and column; nothing falls back to defaults.

```toml
backend = "auto"          # auto (herdr, else Orca if running, else pty) | pty | orca | herdr
max_workers = 4           # concurrent workers per mission (not across missions)
max_rounds = 3            # QA → Impl rework rounds before the mission is blocked
task_timeout_min = 45     # a task running longer is...
timeout_action = "mark"   # ...shown as stalled ("mark") or stopped and blocked ("kill")
idle_nudge_min = 10       # silent this long: one nudge; again: stalled (0 = off)
plan_approval = true      # false: go from Plan straight to Recon
impl_agent = "omp"        # planner, recon, impl, qa_verify, qa_ui
review_agent = "codex"    # qa_review
ring_bytes = 65536        # output kept per PTY session for `dbot tail`
lead_timeout_secs = 600   # a lead turn running longer is killed
lead_cmd = ["sh", "-c", "echo $1", "lead"]   # replaces the real lead; the message is appended (tests)
usage_cmd = ["omp", "usage", "-j"]          # what `dbot usage` runs
models_cmd = ["omp", "models", "--json"]    # lists the models the GUI's session form offers

# Override or add an agent. "Read <task dir>/prompt.md and follow it exactly." is appended as
# the last argument. oneshot_cmd (optional) runs every role but impl: those sessions are never
# resumed, so a non-interactive mode avoids dialogs that would stall them.
[agents.omp]
cmd = ["omp", "--auto-approve", "--model", "sonnet"]
```

Built-in agents: `omp` (`omp --auto-approve`), `claude` (`claude --dangerously-skip-permissions`),
`codex` (`codex --dangerously-bypass-approvals-and-sandbox`; other roles than impl use
`codex exec --dangerously-bypass-approvals-and-sandbox --skip-git-repo-check`), `fake`.

## Desktop app

`apps/dbot-gui` is a Tauri 2 + Svelte app: workspace chat, live task graph, and worker
output, prompts, results, and inbox. It attaches to the daemon's socket (`subscribe`)
and updates from pushed events. It is not part of the Cargo workspace.

```sh
cd apps/dbot-gui
npm install
npx tauri build --no-bundle      # → src-tauri/target/release/dbot-gui
./src-tauri/target/release/dbot-gui
npx tauri dev                    # hot-reload development
```

Needs the WebKitGTK 4.1 development packages (`libwebkit2gtk-4.1-dev`).

## Files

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
