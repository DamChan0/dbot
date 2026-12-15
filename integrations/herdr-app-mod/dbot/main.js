// Dbot missions: polls `dbot status --json`, shows missions → tasks, and acts on them
// (approve/reject plans, retry tasks, cancel missions, jump to a worker's terminal).

import { View, div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { exec, hc, run, theme, terminals, panes, notify, openOverlay, home, readTextFile, checking, window, nextCommand } from "herdr";

// `dbot status` starts the engine when it isn't running; the panel must only watch, so it asks
// only when the socket exists (paths as in crates/dbotd/src/paths.rs).
// ponytail: a stale socket after a crash still lets `dbot status` restart the engine.
const STATUS = `case "$XDG_RUNTIME_DIR" in /*) s="$XDG_RUNTIME_DIR/dbot.sock";; *) s="\${XDG_STATE_HOME:-$HOME/.local/state}/dbot/dbot.sock";; esac
[ -S "$s" ] || { echo "engine not running" >&2; exit 3; }
exec dbot status --json`;

const POLL = 2000;
const MAX_BACKOFF = 30000;
const TROUBLE = new Set(["stalled", "blocked", "failed"]);
const ANSI = /\x1b\[[0-9;?]*[ -\/]*[@-~]|\x1b\][^\x07]*(\x07|\x1b\\)|\r/g;

const firstLine = (s) => (s ?? "").split("\n").map((l) => l.replace(/^[#>*\-\s]+/, "").trim()).find(Boolean) ?? "";
const live = (m) => !m.cancelled && m.phase !== "done";

export default class Dbot extends View {
  init(_props, cx) {
    this.data = null; // last good snapshot
    this.raw = "";
    this.down = null; // why the last poll failed
    this.toggled = new Set(); // missions folded/unfolded against their default
    this.open = new Set(); // expanded task ids
    this.tails = {}; // task id → last lines
    this.pending = null; // {cmd, id} waiting on the confirm dialog
    if (checking()) return;
    cx.spawn(async (cx) => {
      for (;;) {
        const c = await nextCommand();
        if (this.pending?.cmd === c) {
          const { cmd, id } = this.pending;
          this.pending = null;
          this.act(cx, cmd, id);
        }
      }
    });
    cx.spawn(async (cx) => {
      let wait = POLL;
      for (;;) {
        if (window()?.visible === false) { await cx.sleep(POLL * 2); continue; }
        wait = (await this.poll(cx)) ? POLL : Math.min(wait * 2, MAX_BACKOFF);
        await cx.sleep(wait);
      }
    });
  }

  async poll(cx) {
    let r;
    try { r = await exec("sh", ["-c", STATUS], { timeout: 10000 }); }
    catch (e) { r = { code: -1, stdout: "", stderr: String(e?.message ?? e) }; }
    if (r.code === 0) {
      if (r.stdout !== this.raw || this.down) {
        try { this.data = JSON.parse(r.stdout); } catch (e) { return this.fail(cx, `bad status JSON: ${e}`); }
        this.raw = r.stdout;
        this.down = null;
        cx.notify();
      }
      return true;
    }
    return this.fail(cx, firstLine(r.stderr) || `dbot exited ${r.code}`);
  }

  fail(cx, why) {
    if (this.down !== why) { this.down = why; cx.notify(); }
    return false;
  }

  // Click handlers' cx dies with the call: the exec and re-poll run in a task.
  act(cx, ...args) {
    cx.spawn(async (cx) => {
      const r = await exec("dbot", args.map(String), { timeout: 30000 }).catch((e) => ({ code: -1, stderr: String(e?.message ?? e) }));
      if (r.code !== 0) notify({ title: `dbot ${args.join(" ")} failed`, body: firstLine(r.stderr), level: "error" });
      await this.poll(cx);
    });
  }

  confirm(cmd, id, title, detail) {
    this.pending = { cmd, id };
    openOverlay({ mod: "confirm", kind: "dialog", width: 420, height: 180, props: { title, detail, command: { name: `dbot.${cmd}` } } });
  }

  // The live herdr terminal running a task, or undefined once it finished.
  liveTerm(name) {
    return name ? terminals().find((x) => x.state === "live" && x.name === name) : undefined;
  }

  focus(addr) {
    if (panes().some((p) => p.terminal === addr)) run("pane.focus", { terminal: addr });
    else run("terminal.peek", { terminal: addr });
  }

  toggleTask(cx, m, t) {
    if (this.open.delete(t.id)) return cx.notify();
    this.open.add(t.id);
    cx.notify();
    cx.spawn(async (cx) => {
      // Saved when the engine stalls or blocks a task; otherwise the terminal's screen
      // (herdr keeps finished ones), else the engine's buffer for a PTY session.
      let text = await readTextFile(`${home()}/.local/state/dbot/missions/${m.id}/tasks/${t.id}/tail.txt`).catch(() => null);
      if (!text) {
        const r = await (t.terminal ? hc(["read", t.terminal]) : t.session != null ? exec("dbot", ["tail", String(t.session)]) : null)?.catch(() => null);
        if (r?.code === 0) text = r.stdout;
      }
      this.tails[t.id] = (text ?? "").replace(ANSI, "").split("\n").filter((l) => l.trim()).slice(-12);
      cx.notify();
    });
  }

  button(t, id, label, onClick, danger = false) {
    return div().id(id).flex_none().px(7).h(20).rounded(5).border_1().border_color(danger ? t.blocked : t.input)
      .text_size(11).text_color(danger ? t.blocked : t.foreground).cursor_pointer().hover((s) => s.bg(t.hover))
      .on_click((_e, cx) => { cx.stop_propagation(); onClick(cx); }).child(label);
  }

  statusColor(t, s) {
    return { running: t.working, done: t.done, failed: t.ansi1 ?? t.blocked, blocked: t.blocked, stalled: t.blocked }[s] ?? t.dim;
  }

  taskRow(t, m, task) {
    const open = this.open.has(task.id);
    const trouble = TROUBLE.has(task.status);
    const term = this.liveTerm(task.terminal);
    const where = `${task.role}${task.slice != null ? `#${task.slice}` : ""} r${task.round}`;
    const note = firstLine(task.result?.summary) || task.ask || task.reason || "";
    const row = h_flex().id(`t-${task.id}`).gap(6).px(6).h(24).items_center().rounded(6).cursor_pointer()
      .hover((s) => s.bg(t.hover))
      .on_click((_e, cx) => (term && !open && !trouble ? this.focus(term.address) : this.toggleTask(cx, m, task)))
      .child(div().flex_none().size(7).rounded(4).bg(this.statusColor(t, task.status)))
      .child(div().flex_none().text_color(task.status === "retried" ? t.dim : t.foreground).child(where))
      .child(div().flex_none().text_color(this.statusColor(t, task.status)).child(task.status))
      .child(div().flex_1().min_w(0).truncate().text_color(t.muted).child(note))
      .when(Boolean(term), (el) => el.child(this.button(t, `go-${task.id}`, "↗", () => this.focus(term.address))))
      // An earlier round's failure was already handled (QA rework); only the current round can be retried.
      .when(trouble && live(m) && task.round === m.round, (el) => el.child(this.button(t, `retry-${task.id}`, "Retry", (cx) => this.act(cx, "retry", task.id))));
    if (!open) return row;
    const tail = this.tails[task.id];
    return v_flex().child(row).child(
      v_flex().ml(19).mr(6).mb(4).p(6).gap(2).rounded(6).bg(t.raised).text_size(11)
        .when(Boolean(task.reason), (el) => el.child(div().text_color(t.blocked).child(`reason: ${task.reason}`)))
        .when(Boolean(task.ask), (el) => el.child(div().text_color(t.accent).child(`asks: ${task.ask}`)))
        .when(Boolean(task.result?.summary), (el) => el.child(div().text_color(t.muted).child(firstLine(task.result.summary))))
        .child(div().text_color(t.dim).child(task.terminal ? `terminal ${task.terminal}` : task.session != null ? `${task.backend ?? ""} session ${task.session}` : "no session"))
        .children((tail ?? ["…"]).map((l, i) => div().id(`tl-${task.id}-${i}`).font_family("JetBrains Mono, monospace").text_color(t.foreground).truncate().child(l))));
  }

  missionBlock(t, m) {
    const unfolded = live(m) !== this.toggled.has(m.id);
    const phase = m.cancelled ? "cancelled" : m.phase;
    const color = m.cancelled ? t.dim : { done: t.done, blocked: t.blocked, plan_review: t.accent }[m.phase] ?? t.working;
    const head = h_flex().id(`m-${m.id}`).gap(6).px(6).h(28).items_center().rounded(6).cursor_pointer().hover((s) => s.bg(t.hover))
      .on_click((_e, cx) => { if (!this.toggled.delete(m.id)) this.toggled.add(m.id); cx.notify(); })
      .child(div().flex_none().text_color(t.dim).child(unfolded ? "▾" : "▸"))
      .child(div().flex_none().text_color(t.dim).child(`#${m.id}`))
      .child(div().flex_1().min_w(0).truncate().font_medium().text_color(live(m) ? t.foreground : t.muted).child(firstLine(m.title)))
      .child(div().flex_none().text_size(11).text_color(color).child(`${phase} · r${m.round}`));
    const actions = h_flex().gap(6).pl(22).pb(4)
      .when(m.phase === "plan_review" && !m.cancelled, (el) => el
        .child(this.button(t, `ap-${m.id}`, "Approve", (cx) => this.act(cx, "approve", m.id)))
        .child(this.button(t, `rj-${m.id}`, "Reject", () => this.confirm("reject", m.id, `Reject the plan of mission ${m.id}?`, "The planner runs again."))))
      .when(live(m), (el) => el.child(this.button(t, `cx-${m.id}`, "Cancel", () => this.confirm("cancel", m.id, `Cancel mission ${m.id}?`, `${firstLine(m.title)}\n\nIts workers are stopped.`), true)));
    return v_flex().id(`mb-${m.id}`).pb(4)
      .child(head)
      .when(unfolded, (el) => el
        .when(live(m), (el) => el.child(actions))
        .children((m.tasks ?? []).map((task) => this.taskRow(t, m, task))));
  }

  render(_cx) {
    const t = theme();
    const missions = [...(this.data?.missions ?? [])].sort((a, b) => live(b) - live(a) || b.id - a.id);
    const header = h_flex().h(32).px(10).gap(8).items_center().border_b(1).border_color(t.border)
      .child(div().flex_1().font_semibold().text_color(t.foreground).child("Dbot"))
      .when(Boolean(this.data?.backend), (el) => el.child(div().text_size(11).text_color(t.dim).child(this.data.backend)))
      .child(div().size(7).rounded(4).bg(this.down ? t.blocked : this.data ? t.done : t.dim));
    const body = this.down && !this.data
      ? v_flex().p(12).gap(8).text_color(t.muted)
        .child(div().text_color(t.foreground).child(this.down === "engine not running" ? "Engine not running" : "dbot unavailable"))
        .child(div().text_size(11.5).child(this.down))
        .child(h_flex().child(this.button(t, "start", "Start engine", (cx) => this.act(cx, "status"))))
      : !missions.length
        ? div().p(12).text_color(t.dim).child(this.data ? "No missions" : "Loading…")
        : v_flex().id("missions").flex_1().min_h(0).p(4).overflow_y_scrollbar().children(missions.map((m) => this.missionBlock(t, m)));
    return v_flex().id("root").size_full().bg(t.chrome).text_size(12.5)
      .child(header)
      .when(Boolean(this.down && this.data), (el) => el.child(div().px(10).py(4).text_size(11).text_color(t.blocked).child(`${this.down} (showing last snapshot)`)))
      .child(body);
  }
}
