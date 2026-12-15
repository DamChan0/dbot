# dbot herdr plugin

Shows `dbot watch` (missions, tasks, status, stall reasons) inside herdr. Needs `dbot` on `PATH`.

```sh
herdr plugin link /home/damchan/project/dbot/integrations/herdr-plugin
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

In the board: `j`/`k` select, `a` approve, `r` retry, `c` cancel, `t` tail, `Enter` attaches to the
worker's herdr-core terminal (`hc attach dbot-t<task>`, `ctrl+\` comes back), `q` closes.
