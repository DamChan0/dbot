---
name: dbot
description: Delegate or 위임 coding work with Dbot. Use for parallel workers, Dbot missions, a follow-up to a named worker, or asking another model family to review.
---

# Delegate with Dbot

If `dbot` is not installed, use `npx github:DamChan0/dbot` (no GitHub login required).

In Claude Code or OMP, type `/dbot <task>` to load this skill and forward the task. In other agents, select the `dbot` skill by name.

If you installed this skill by copying or linking `skill/`, run `dbot skill install --yes` once; never run it without `--yes` from an agent, because on a terminal it opens an interactive picker. It is idempotent and wires the agent commands, Herdr plugin, desktop mod, and OMP `includeSkills` entry when available. Check `dbot skill status`; leave conflicts in place unless the user approves replacing them.

- **`run`** — one scoped task. Blocks for the result unless detached. Use separate runs for independent slices.
- **`mission`** — an outcome that needs planning, approval, parallel implementation, and QA/rework.
- **`chat`** — a conversation with a workspace lead (BOT), including asking it to create a mission. Use the desktop chat when you want to watch the graph or inspect workers.

Before heavy work, check usage and choose an `--agent` and `--model` with headroom. Use explicit model selection if the CLI's default or configured difficulty route will not do.

```sh
dbot skill status
dbot usage
dbot run 'Write hello.txt containing hi; report the path' --cwd "$root/demo"
```

Use the working folder in place of `$root/demo`. Write each task as a self-contained spec: objective, allowed files and exclusions, dependencies, acceptance checks, and the evidence to return. For long specs, supply `@spec.md` as the task argument. Workers must not push, SSH, deploy, or publish. If external work is required, return a blocker naming the command, target, and reason. Real workers run with approval prompts disabled; inspect the diff and run the relevant checks before integrating it.

## Parallel runs

Start independent tasks with `--detach`, then join once. Use isolated folders or distinct worktrees when edits may collide. `--worktree new` creates a branch/worktree from `HEAD`; Dbot does not merge it for you.

```sh
a=$(dbot run 'Implement A' --cwd "$root/a" --detach)
b=$(dbot run 'Implement B' --cwd "$root/b" --detach)
c=$(dbot run 'Implement C' --cwd "$root/c" --detach)
dbot wait --all
```

Never poll in loops. `--all` waits for the solo runs still unsettled when the request is made; pass explicit IDs when you also need already-settled results. `run`/`wait` exit 0 on success, 1 on failure, and 2 on a blocker or cancellation. Read each result before acting on it.

## Follow-up and review

```sh
dbot run 'Write hello.txt; remember the file name' --cwd "$root/demo" --worker parser
dbot workers
dbot run 'Review parser error handling; report findings, do not edit' --cwd "$root/demo" --agent codex
```

For the next turn, repeat `--worker parser` with the new prompt and original `--cwd`; omit `--worktree`. A named worker retains its conversation, folder, agent and model; follow-ups queue. Use `--agent codex` for an independent review of omp or Claude work; choose another family for Codex-authored work. Include the expected checks and ask for concrete findings without edits.

## Coordinate and recover

- Use `dbot status` to find mission/run IDs, task IDs, and pending asks. They are not interchangeable.
- `dbot send TASK 'Inspect this screenshot' --file PATH` sends a regular file to a running task. Repeat `--file` for multiple files and use absolute paths. Use `dbot send lead TEXT --workspace w0` for the lead or `dbot send --broadcast MISSION TEXT` for a mission's running workers.
- Inside a worker, `dbot ask 'Use tabs or spaces?'` blocks and prints the response. From outside, use `dbot answer TASK 'Use spaces'` with the task ID from status.
- Inspect a mission's plan and get approval before `dbot approve MISSION`. Use `dbot reject MISSION 'Keep the regression test in scope'` when it needs changes.
- Use `dbot retry TASK` to retry a failed, blocked, or stalled task. `dbot cancel ID` stops a mission or solo run. `dbot remove ID…` moves finished missions to history (`dbot history`). Prefer fixing the cause before retrying.
- `dbot watch` opens the live board, also available from `herdr plugin action invoke dbot.watch.status`. Use `dbot watch --mission ID` for one mission. Workers use Dbot-owned PTYs by default; select a task and press Enter for its recent output. With explicit `backend = "herdr"`, Enter attaches to the terminal; `hc read dbot-tTASK` reads its output.

[CLI reference](references/cli-reference.md) · [Worker result, ask and inbox contract](references/result-contract.md)

[Desktop guide](https://github.com/DamChan0/dbot/blob/main/docs/gui.md) · [Install and configuration](https://github.com/DamChan0/dbot#install)
