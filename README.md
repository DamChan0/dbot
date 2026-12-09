# dbot

A small Rust daemon that runs a coding *mission* with a team of agent CLIs (omp, claude, codex):

```
Plan → PlanReview (you approve) → Recon → Impl (parallel slices) → QA → Done
                                           ↑______ QA failed (max_rounds) ___|
```

Workers run in Orca terminal tabs when Orca is running (you watch them live), otherwise in
PTYs owned by the daemon. Workers report only through `result.json` / `ask.json` in their task
directory; the engine never parses their terminal output.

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
you can put `impl_agent = "fake"` and `review_agent = "fake"` in the config.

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
  mission is done. Orca tabs of finished work stay open.
- Orca: if the agent in an impl tab has exited, a QA rework round starts a new tab with the
  previous attempt's summary and the QA findings in its prompt. `dbot tail` is not available
  there (read the tab). An Orca spawn fails unless `--cwd` is inside a workspace Orca knows
  (`orca-ide repo add --path <dir>`); use `backend = "pty"` otherwise.
- `--isolate` (a worktree per mission) is not supported (미지원) and is refused.

**Risk:** real workers run with tool approval turned off (`omp --auto-approve`,
`claude --dangerously-skip-permissions`, `codex --dangerously-bypass-approvals-and-sandbox`), so
they edit files and run commands in `--cwd` without asking. The prompt forbids push, deploy,
ssh, scp and rsync, but nothing enforces it: use a repo you can reset, and review the diff.

## Configuration

`~/.config/dbot/config.toml` (all keys optional). A file that does not parse, an unknown key or
an unknown agent stops the daemon with the line and column; nothing falls back to defaults.

```toml
backend = "auto"          # auto (Orca if running, else pty) | pty | orca
max_workers = 4           # concurrent workers per mission (not across missions)
max_rounds = 3            # QA → Impl rework rounds before the mission is blocked
task_timeout_min = 45     # a task running longer is...
timeout_action = "mark"   # ...shown as stalled ("mark") or stopped and blocked ("kill")
plan_approval = true      # false: go from Plan straight to Recon
impl_agent = "omp"        # planner, recon, impl, qa_verify, qa_ui
review_agent = "codex"    # qa_review
ring_bytes = 65536        # output kept per PTY session for `dbot tail`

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

`apps/dbot-gui` is a Tauri 2 + Svelte viewer: mission list, phase stepper, live task graph,
session output/prompt/result. Its only actions are approve, reject, answer and cancel. It attaches
to the running daemon's socket (`subscribe`) and updates from pushed events; start the daemon first
(`dbot daemon`, or any `dbot` command). It is not part of the cargo workspace.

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
- `$XDG_RUNTIME_DIR/dbot.sock` (mode 0600): line-delimited JSON API used by the CLI. Without
  `XDG_RUNTIME_DIR` it is `$XDG_STATE_HOME/dbot/dbot.sock` (state dir 0700). SIGTERM/SIGINT
  remove it.
