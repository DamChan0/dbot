# Dbot panel for the Herdr app

`dbot/` shows one row per mission with its title, phase, round and checklist progress. Open a mission to view its checklist, worker graph, or logs and errors. **Missions** returns to the list.

- The panel subscribes to the Dbot engine. It never starts the engine just to watch it; use **Start engine** or **Reconnect** if disconnected.
- The mission header offers **Approve plan**, **Reject**, **Retry**, **Cancel**, and **Answer** when applicable. Plan rejection accepts a reason; cancellation asks for confirmation.
- In **Log / Errors**, click a task to expand its output. The ↗ button focuses a live Herdr terminal, or opens a peek when it has no pane.

## Install

```sh
dbot skill install
herdr-app check "${HERDR_APP_HOME:-$HOME/.config/herdr-app}/mods/dbot"
```

The first time herdr-app sees the folder, it docks the panel on the right of the layout you are viewing (`mod.json`: `place: right`, 340 px). The command palette also lists **Dbot missions**, which opens the panel as an overlay.

## Uninstall

```sh
dbot skill uninstall
```

Then remove the `{ "content": { "mod": "dbot" } }` block that herdr-app added to `~/.config/herdr-app/layouts/<layout>.json`.

`dbot` must be on the `PATH` of your login environment, because herdr-app runs programs there. Expanded tasks show the saved `~/.local/state/dbot/missions/<m>/tasks/<t>/tail.txt`. Without that file they show `hc read <terminal>` for herdr tasks, or `dbot tail <session>` for PTY tasks.
