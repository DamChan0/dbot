# Worked examples

Outputs below are **fake-mode excerpts** from actual CLI runs. The fake worker emits canned results and can write demonstration files. Use disposable folders, not a real project. IDs are examples; use the IDs from your own daemon. The [desktop example](#7-create-a-mission-from-desktop-chat) uses the installed GUI.

## Set up a sandbox

Use two shells that share the isolated environment. `jq` is needed for the fake ask, recall, and inbox fixtures. `dbot` must already be on `PATH`.

```sh
root=$(mktemp -d)
export XDG_RUNTIME_DIR=$root/run XDG_STATE_HOME=$root/state
export XDG_CONFIG_HOME=$root/config XDG_DATA_HOME=$root/data
mkdir -p "$root"/{run,config/dbot,demo,a,b,c}
printf '%s\n' 'backend="pty"' 'usage_cmd=["printf", "[]"]' > "$root/config/dbot/config.toml"
```

In a second shell with these variables and `root`, start `dbot daemon --fake` in the foreground. Stop it with Ctrl+C when done. For examples 1–4 the captured runs used `DBOT_FAKE_DELAY=2` in the daemon environment.

## 1. Run a single task

```sh
dbot usage
dbot run 'Write hello.txt containing hi; report the path' --cwd "$root/demo"
```

```text
{
  "blockers": [],
  "files_changed": [
    "hello.txt"
  ],
  "status": "done",
  "summary": "wrote hello.txt",
  "verification": ""
}
```

The fake usage command reports no provider limits. In real work, check for headroom before fanning out.

## 2. Fan out three tasks and join

```sh
a=$(dbot run 'Implement A' --cwd "$root/a" --detach)
b=$(dbot run 'Implement B' --cwd "$root/b" --detach)
c=$(dbot run 'Implement C' --cwd "$root/c" --detach)
dbot wait --all
```

```text
run 1
{
  "blockers": [],
  "files_changed": [
    "hello.txt"
  ],
  "status": "done",
  "summary": "wrote hello.txt",
  "verification": ""
}
```

The run also printed `run 2` and `run 3` with the same canned result in their own folders. `dbot wait "$a" "$b" "$c"` includes already-settled runs too. Real tasks need self-contained scopes and acceptance checks.

## 3. Follow up with a named worker

```sh
dbot run 'Write hello.txt; remember the file name' --cwd "$root/demo" --worker parser
dbot run 'fake:recall' --cwd "$root/demo" --worker parser
dbot workers
```

```text
  "summary": "remembered hello.txt",
parser  fake  default  idle  last run: 5
```

`fake:recall` is a test prompt. With a real worker, write the next instruction in ordinary language and reuse its worker name and original folder.

## 4. Request an independent review

```sh
dbot run 'Review parser error handling; report findings, do not edit' --cwd "$root/demo" --agent codex
```

```text
  "status": "done",
  "summary": "wrote hello.txt",
```

The fake daemon overrides agent selection and does not perform any review; the excerpt is not a Codex finding. On a real daemon this selects Codex for independent review of work by another family.

## 5. Answer a worker's question

```sh
q=$(dbot run 'fake:ask' --cwd "$root/demo" --detach)
dbot status
```

Check status once the worker has asked. The fake worker itself runs `dbot ask 'Use tabs or spaces?'`.

```text
      asks: Use tabs or spaces?  (dbot answer 458752 "...")
```

```sh
dbot answer 458752 'Use spaces'
dbot wait "$q"
```

```text
run 7
{
  "blockers": [],
  "files_changed": [],
  "status": "done",
  "summary": "Use spaces",
  "verification": ""
}
```

## 6. Send a screenshot and approve a bug-fix mission

Start with a fresh sandbox and daemon. Set `DBOT_FAKE_WAIT_INBOX=1` and `DBOT_FAKE_QA_FAILS=0` in the daemon's environment before startup. Run the following from the Dbot checkout so the screenshot path points at an actual PNG. Send the attachment while the planner is **running**; it then produces a plan.

```sh
screenshot=$PWD/docs/img/first-launch.png
dbot mission create 'Fix the parser and verify the regression' --cwd "$root/demo"
dbot send 0 'Inspect this screenshot' --file "$screenshot"
```

```text
mission 0
inbox 0001
```

After the planner finishes, inspect `dbot status`. To exercise rejection, run `dbot reject 0 'Keep the regression test in scope'` and send the screenshot to the *new* planner task (`dbot send 1 'Inspect this screenshot' --file "$screenshot"` in this run). When status shows the revised plan in `plan_review`, approve it:

```sh
dbot approve 0
```

After implementation and QA, `dbot status` included:

```text
   task 3 impl #0 r0: done session 3  wrote a.txt
   task 4 impl #1 r0: done session 4  wrote b.txt
   task 5 qa_verify r0: done session 5  verified
   task 6 qa_review r0: done session 6  qa_review ok
```

In fake mode these are demonstration files, not a parser fix. The fake planner copied `0001-first-launch.png`; the copied bytes matched the attachment.

## 7. Create a mission from desktop chat

Use an isolated [fake-mode desktop session](gui.md#fake-mode-and-keyboard). Create a session named **Demo** in an empty folder. In its lead chat, type `Write a.txt and b.txt` and press Enter. The fake lead creates a mission rather than sending the request to a real model. In the captured session the chat showed:

```text
미션 0 시작했습니다: Write a.txt and b.txt
mission m0: 계획 승인 대기
```

[See the actual mission card and graph](img/mission.png). Review the two proposed slices and click **승인** if you want the fake workers to proceed.
