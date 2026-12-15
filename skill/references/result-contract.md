# Worker file contract

Dbot puts the task prompt in the task directory (`DBOT_TASK_DIR`). Follow the role and file ownership in that prompt. Terminal output alone is not a result.

## `result.json`

Write `result.json.tmp` in the task directory and rename it to `result.json` after the JSON is complete. Only `status` is required (`done`, `failed`, or `blocked`), but always include a useful summary and evidence:

```json
{
  "status": "done",
  "summary": "Fixed the parser's empty-input error",
  "files_changed": ["src/parser.rs"],
  "verification": "Parser regression test passed",
  "blockers": []
}
```

`files` optionally lists returned attachments by absolute path or path relative to the task directory. Planners supply `slices` (each has `name`, optional `files`, and zero-based `deps`), and set `ui_change` if UI verification is needed. QA can identify slices to rework via zero-based `failed_slices`. For `blocked`, name the exact decision or command, target, and reason.

Use optional `"todos_done": [1, 4]` to check completed mission items by ID. IDs are shown in the worker prompt and `dbot todo <mission>`; they are not slice indexes. Report only work actually completed, even if the result is blocked. Planners put their Markdown `## Steps` checklist in `summary`; a step whose text exactly matches a slice name is checked when that slice finishes.

## `ask.json`

Prefer `dbot ask` from inside the worker. It writes `ask.json` atomically with `question` and `helper: true`, waits for `answer.json`, and prints the reply. Use the current attempt's task directory if an interactive session has been resumed. Legacy interactive workers can write `{"question":"…"}` to `ask.json.tmp`, rename it to `ask.json`, and wait for the coordinator's reply in the terminal. Do not write a second ask while one is pending.

## `inbox/`

`dbot send` writes a numbered JSON manifest such as `inbox/0001.json` with `seq`, `ts` (Unix milliseconds), `from`, `text`, and `files`. Read the files it names from the same directory. Interactive workers receive a terminal notice; print-mode workers should inspect the inbox between steps and before submitting the result. Attachments may be hard links: treat them as read-only.
