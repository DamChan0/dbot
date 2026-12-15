---
name: dbot
description: Delegate coding tasks through Dbot. Use for one-off tasks, parallel runs, follow-ups with named workers, or full missions that need a reviewed plan and QA.
---

# Delegate with Dbot

Use `dbot run` for a concrete task. Specify the scope, files, acceptance checks and working directory. Use `dbot mission create` when a planner should split the work and you need plan approval and QA with rework.

```sh
dbot run "Fix the parser; run the parser tests" --cwd /repo --json
dbot run @worker-spec.md --cwd /repo --file /tmp/design.png --agent omp --difficulty moderate --qa
dbot run "Implement the CLI" --cwd /repo --worker cli --worktree new
dbot run "Address the review findings" --cwd /repo --worker cli
dbot workers
```

Each named worker keeps its conversation and working directory; follow-ups queue. Use different names and `--worktree new` for workers that must edit in isolation. Follow-ups use the original `--cwd` and omit `--worktree`. `--model` overrides a configured difficulty route. `--workspace w0` groups the run with the workspace and supplies its default cwd.

## Parallel work and dependencies

```sh
a=$(dbot run "Implement A" --cwd /repo --detach)
b=$(dbot run "Implement B" --cwd /repo --detach)
c=$(dbot run "Validate A and B" --cwd /repo --after "$a" --after "$b" --detach)
dbot wait --all --json
# Or wait for these IDs only, including any that already finished:
dbot wait "$a" "$b" "$c" --json
```

`--detach` prints only the ID. `wait` blocks without polling; `--all` takes the presently unsettled solo runs. Run/wait exit 0 on success, 1 for failure, 2 for blocked or cancelled. Read every result before acting on it.

## Communicate and supervise

- `dbot status --json`: run, task and session IDs, pending questions and results.
- Inside a worker, `dbot ask "question"` waits and prints the answer. The coordinator replies with `dbot answer <task> "answer"`.
- `dbot send <task> "message" --file /absolute/path`: send text and files to a running worker; repeat `--file` as needed. Print-mode workers check their inbox between steps.
- `dbot retry <task>` starts another attempt; `dbot cancel <id>` stops the run. `dbot tail <session>` reads recent PTY output.
- `dbot usage [--refresh]` checks provider usage.
- For full missions, inspect the proposed plan and get authorization before `dbot approve <id>`; `dbot reject <id> "reason"` sends it back for revision.

Workers must not push, SSH, deploy, or publish. If any is required, report `blocked` with the exact command and reason. The prompt is not a sandbox: delegate only in a trusted working directory and inspect the resulting diff.
