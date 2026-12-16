# Dbot panel for the Herdr app

`dbot/` has two tabs. **진행** lists active missions: title, phase, round and checklist progress, and for each unfinished mission an inline pipeline (Plan › Review › Recon › Impl × N › QA; one dot per task coloured by status, the running stage highlighted, each rework round on its own line). Opening a mission starts on its Graph tab; Todo and Log / Errors are one click away. **Missions** returns to the list.

Finished missions (done, failed, cancelled) show a **×** that moves them to **기록**. Dbot also moves the oldest finished ones there once more than 5 are listed (`keep_finished`); running, blocked and plan-review missions are never moved. **기록** shows the newest 30 (`history_limit`) with final phase, finish time and todos; an entry opens read-only. Older entries are deleted with their files.

- The panel subscribes to the Dbot engine. It never starts the engine just to watch it; use **Start engine** or **Reconnect** if disconnected.
- The mission header offers **Approve plan**, **Reject**, **Retry**, **Cancel**, and **Answer** when applicable. Plan rejection accepts a reason; cancellation asks for confirmation.
- In **Log / Errors**, click a task to expand its output. The ↗ button focuses a live Herdr terminal, or opens a peek when it has no pane.
- Clicking a mission's name (in the list or the detail header) switches Herdr to the terminal of the agent session that started it. The terminal is matched exactly by its own label, e.g. omp's `omp.session_file` ending in `_<session id>.jsonl`, whether or not Herdr recognises the program as an agent. Title and folder are never used to guess. If the mission has no origin session, the session ended, or no or several live terminals carry that label, nothing is focused: a warning toast says why and the mission detail opens instead. Clicking anywhere else on the mission still opens its Graph.

## Install

```sh
dbot skill install
herdr-app check "${HERDR_APP_HOME:-$HOME/.config/herdr-app}/mods/dbot"
```

The first time herdr-app sees the folder, it docks the panel on the right of the layout you are viewing (`mod.json`: `place: right`, 360 px). The command palette also lists **Dbot missions**, which opens the panel as an overlay.

## Uninstall

```sh
dbot skill uninstall
```

Then remove the `{ "content": { "mod": "dbot" } }` block that herdr-app added to `~/.config/herdr-app/layouts/<layout>.json`.

`dbot` must be on the `PATH` of your login environment, because herdr-app runs programs there. Expanded tasks show the saved `~/.local/state/dbot/missions/<m>/tasks/<t>/tail.txt`. Without that file they show `hc read <terminal>` for herdr tasks, or `dbot tail <session>` for PTY tasks.
