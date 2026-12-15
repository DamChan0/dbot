# dbot herdr plugin

Shows `dbot watch` (missions, tasks, status, stall reasons) inside herdr. Needs `dbot` on `PATH`.

```sh
dbot skill install
herdr plugin action invoke dbot.watch.status                         # board in a new tab
herdr plugin pane open --plugin dbot.watch --entrypoint popup        # 80% popup
```

Bind a key in herdr's config:

```toml
[[keys.command]]
key = "prefix+d"
type = "plugin_action"
command = "dbot.watch.status"
description = "dbot board"
```

In the board: `j`/`k` select, `a` approve, `r` retry, `c` cancel, `t` show recent output,
and `q` close. For a PTY task (the default), `Enter` shows recent output. With the
Herdr backend, `Enter` attaches to the worker's terminal (`ctrl+\` comes back).
With the Orca backend, it opens the worker's tab.
