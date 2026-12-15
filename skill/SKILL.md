---
name: dbot
description: Hand a multi-step coding task to Dbot, which runs it as a mission (plan → approval → recon → parallel implementation → QA with rework) with agent workers. Use when the user asks to "run this with dbot", "start a dbot mission", or to check, approve or answer a running mission.
---

# Dbot

`dbot` is a CLI for the `dbotd` engine. Any `dbot` command starts the daemon if it is not running.

## Phases

`plan → plan_review → recon → impl → qa → done`, or `blocked`.

- **plan**: one planner splits the goal into slices. Each slice owns a set of files and may depend on other slices.
- **plan_review**: the mission waits for `dbot approve <m>`, or `dbot reject <m> "<what to change>"` to re-plan (the planner gets the rejected plan and the reason). Show the user the slices from `dbot status` first and let them decide; do not approve on your own unless they told you to.
- **recon**: one read-only worker reports the current code and the test commands.
- **impl**: one worker per slice. A slice starts after its dependencies, with up to `max_workers` at once.
- **qa**: `qa_verify` (build/test/acceptance), `qa_review` (a reviewer from a different model family) and `qa_ui` (only for UI changes). Slices that fail go back to their implementer for the next round. A mission that still fails after `max_rounds` rounds becomes `blocked`.
- Workers report only through `result.json` and `ask.json`. Terminal output is never parsed.

## Workers and liveness

- `backend` (config, shown first in `dbot status`): `auto` picks herdr-core if its server answers, else Orca, else a PTY owned by the daemon. On herdr each worker is a herdr-core terminal named `dbot-t<task>` (labels `dbot_mission`, `dbot_task`, `dbot_role`, `dbot_round`); `dbot status` shows it as `terminal dbot-t<task>`. Watch or type into it with `hc attach dbot-t<task>` (ctrl+\ detaches) or `hc read dbot-t<task>`.
- A worker that dies without `result.json` is retried once automatically (status `retried`, reason `worker exited without result.json ...`); a second crash blocks the task.
- A worker silent for `idle_nudge_min` gets one nudge typed into it ("result.json is not written yet"); silent as long again, or running past `task_timeout_min`, it becomes `stalled`. Stalled is not killed: a late result is still accepted.
- For stalled, blocked, failed and retried tasks `dbot status` prints `reason:` and the last lines of the worker's output, saved in `~/.local/state/dbot/missions/<m>/tasks/<task>/tail.txt` (up to 40 lines, plain text).

## Commands

```sh
dbot mission create "<goal with acceptance criteria>" --cwd <repo>   # prints "mission N"
dbot status                    # every mission and its tasks; --json for the full snapshot
dbot watch [--mission N]       # live board (TTY): j/k select, a approve, r retry, c cancel, t tail, Enter attach; q quits. Piped: one status print
dbot approve N | dbot reject N "<reason>"
dbot answer <task> "<text>"    # reply when status shows "asks: ..." (--force without a question)
dbot send <task> "<message>" --file /absolute/path  # running worker's inbox; repeat --file up to 16
dbot send lead "<message>" [--workspace w0]          # the workspace's lead (default $DBOT_WORKSPACE)
dbot send --broadcast N "<message>"                  # every running task of mission N
dbot retry <task>              # run a failed/blocked/stalled task again; resumes a blocked mission
dbot tail <session>            # recent terminal output of a PTY worker (herdr: hc read dbot-t<task>)
dbot cancel N
dbot ws create <name> --cwd <repo> [--branch b] [--notes "..."] [--context file]...   # workspace w0, w1...
dbot ws list | dbot ws rm <w>  # rm keeps the folder/worktree; refused while a mission runs
dbot chat <w> "<message>" [--file /absolute/path]  # talk to the lead; may start a mission
dbot mission create "<goal>" --workspace <w>   # or env DBOT_WORKSPACE; --cwd defaults to the workspace's
dbot usage [--refresh]         # AI usage limits (omp usage -j, cached 2 min)
```

A workspace groups missions of one folder and gives its workers the notes and context files. Inside a lead turn (`DBOT_WORKSPACE` is set) create missions with `dbot mission create "<goal>" --workspace "$DBOT_WORKSPACE"`.

## Using it

1. Write the title as a full goal with acceptance criteria. Pass `--cwd` as the repo root.
2. Run `dbot status` until the phase is `plan_review`, show the plan summary to the user, then approve or reject as they decide.
3. Look for `asks:` lines and answer them. For a `stalled` task read its `reason:` and tail lines (or `hc read dbot-t<task>` / `dbot tail <session>`); nudge it with `dbot send <task> "..."` or `dbot retry <task>` if it is stuck. A `blocked` mission can be resumed with `dbot retry` on its blocked task once the cause is fixed. Inside a worker (`$DBOT_TASK` set), `dbot send` tells the receiver which task sent it.
4. When the mission is `done`, review the diff yourself. Workers never push or deploy, and neither should you without the user's approval.

Workers run with tool approval turned off, so use repos that can be reset.
