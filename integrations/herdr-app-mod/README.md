# Dbot panel for the Herdr app

`dbot/` is a herdr-app mod that shows dbot missions and lets you act on them. Each mission shows its phase and round, and each task shows its role, slice, round, status and a one-line summary. Stalled, blocked and failed tasks expand to show the reason and the last output lines. Clicking any other task whose terminal has finished expands it the same way.

- Every 2 s the panel runs `dbot status --json`. When a poll fails, the interval doubles, up to 30 s. The panel queries only while the engine socket exists, so watching never starts the engine. When the engine is down, the panel says "Engine not running" and offers a **Start engine** button.
- Buttons: **Approve** and **Reject** (in `plan_review`), **Retry** (for failed, blocked or stalled tasks in a live mission's current round), and **Cancel** (for live missions). Reject and Cancel ask first in Herdr's `confirm` dialog.
- While a task's herdr terminal (`terminal`, named `dbot-t<task>`) is running, clicking the task or its ↗ button focuses that terminal's pane. A terminal without a pane opens in a peek, which has a "keep as tab" option.

## Install

```sh
ln -sfn "$PWD/integrations/herdr-app-mod/dbot" ~/.config/herdr-app/mods/dbot
herdr-app check ~/.config/herdr-app/mods/dbot
```

The first time herdr-app sees the folder, it docks the panel on the right of the layout you are viewing (`mod.json`: `place: right`, 340 px). The command palette also lists **Dbot missions**, which opens the panel as an overlay.

## Uninstall

```sh
rm ~/.config/herdr-app/mods/dbot
```

Then remove the `{ "content": { "mod": "dbot" } }` block that herdr-app added to `~/.config/herdr-app/layouts/<layout>.json`.

`dbot` must be on the `PATH` of your login environment, because herdr-app runs programs there. Expanded tasks show the saved `~/.local/state/dbot/missions/<m>/tasks/<t>/tail.txt`. Without that file they show `hc read <terminal>` for herdr tasks, or `dbot tail <session>` for PTY tasks.
