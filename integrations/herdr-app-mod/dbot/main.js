import { PathBuilder, View, div } from "gpui-kit";
import { Input, InputState, v_flex, h_flex } from "gpui-base";
import { exec, hc, run, theme, terminals, panes, notify, readTextFile, checking, layout, nextCommand } from "herdr";
import { PLACES, move, where } from "./placement.js";

const TROUBLE = new Set(["stalled", "blocked", "failed"]);
const ANSI = /\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07]*(\x07|\x1b\\)|\r/g;
const TABS = ["Todo", "Graph", "Log / Errors"];
const firstLine = (s) => (s ?? "").split("\n").map((l) => l.trim()).find(Boolean) ?? "";
const live = (m) => !m.cancelled && m.phase !== "done";
const finished = (m) => m.cancelled || m.phase === "done" || m.phase === "failed";
const progress = (m) => `${(m.todos ?? []).filter((t) => t.done).length}/${m.todos?.length ?? 0}`;
const pad = (n) => String(n).padStart(2, "0");
const finishedAt = (ms) => {
  if (!ms) return "";
  const d = new Date(ms);
  return `${d.getMonth() + 1}/${d.getDate()} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
};
const statusColor = (t, s) => ({ running: t.working, done: t.done, failed: t.blocked, blocked: t.blocked, stalled: t.blocked, rejected: t.blocked, plan_review: t.accent }[s] ?? t.dim);

const W = 94, H = 42, X = 110, Y = 76, ROOT = 314;
const LABEL = { planner: "Plan", recon: "Recon", impl: "Impl", qa_verify: "Tests", qa_review: "Review", qa_ui: "UI check" };
const QA = ["qa_verify", "qa_review", "qa_ui"];
const empty = (label) => ({ label, status: "queued" });

function pipeline(m) {
  const tasks = m.tasks ?? [];
  const node = (task, label) => ({ task, label, status: task.status });
  const role = (r) => tasks.filter((task) => task.role === r).map((task) => node(task, LABEL[r]));
  const stage = (name, nodes = [], rework = false, short = name) => ({ name, short, nodes: nodes.length ? nodes : [empty(name)], rework });
  const rows = [];
  if (m.kind !== "solo") {
    const plans = role("planner");
    rows.push(stage("PLAN", plans.map((p, i) => i === plans.length - 1 || p.status !== "done" ? p : { ...p, status: "rejected" }), false, "Plan"));
    const progress = m.phase === "plan_review" ? "running" : tasks.some((t) => t.role === "recon") ? "done" : "queued";
    rows.push(stage("PLAN REVIEW", [{ label: "Plan review", status: progress }], false, "Review"));
    rows.push(stage("RECON", role("recon"), false, "Recon"));
  }
  for (let round = 0; round <= m.round; round++) {
    const impl = tasks.filter((task) => task.role === "impl" && task.round === round);
    const qa = tasks.filter((task) => QA.includes(task.role) && task.round === round);
    const implNodes = impl.map((task) => node(task, m.slices?.[task.slice]?.name ?? "Impl"));
    if (round === 0) {
      (m.slices ?? []).forEach((slice, index) => {
        if (!impl.some((task) => task.slice === index)) implNodes.push(empty(slice.name));
      });
    }
    rows.push(stage(`IMPLEMENTATION  /  R${round}`, implNodes, round > 0, "Impl"));
    if (m.kind !== "solo" || qa.length) {
      const qaNodes = qa.map((task) => node(task, LABEL[task.role]));
      for (const role of QA) {
        if ((role !== "qa_ui" || m.ui_change) && !qa.some((task) => task.role === role)) {
          qaNodes.push(empty(LABEL[role]));
        }
      }
      rows.push(stage(`QUALITY  /  R${round}`, qaNodes, false, "QA"));
    }
  }
  return rows;
}

// Sidebar-width pipeline: Plan > Review > Recon > Impl x N > QA, one dot per task; each rework round is its own line.
const aggregate = (t, nodes) => {
  const has = (...s) => nodes.some((n) => s.includes(n.status));
  return has("running") ? t.working : has("failed", "blocked", "stalled") ? t.blocked : has("plan_review") ? t.accent : nodes.every((n) => n.status === "done") ? t.done : t.border;
};

function compactGraph(m, t) {
  const lines = [];
  for (const row of pipeline(m)) {
    if (!lines.length || row.rework) lines.push({ round: row.rework ? Number(row.name.split("R").at(-1)) : 0, stages: [] });
    lines.at(-1).stages.push(row);
  }
  const chip = (row) => {
    const running = row.nodes.some((n) => n.status === "running");
    const color = aggregate(t, row.nodes);
    return v_flex().flex_none().items_center().gap(3).px(5).py(3).rounded(5).border_1().border_color(color)
      .bg(running ? t.raised : t.surface)
      .child(div().text_size(9).text_color(running ? t.working : t.dim).child(row.short))
      .child(h_flex().gap(3).children(row.nodes.map((n) => div().size(8).rounded(4).bg(n.status === "queued" ? t.border : statusColor(t, n.status))
        .when(n.status === "running", (d) => d.border_1().border_color(t.foreground)))));
  };
  return v_flex().gap(4).children(lines.map(({ round, stages }) => h_flex().gap(3).items_center().flex_wrap()
    .when(round > 0, (d) => d.child(div().flex_none().text_size(9).text_color(t.blocked).child(`R${round} ↻`)))
    .children(stages.flatMap((row, i) => [
      ...(i ? [div().flex_none().text_size(10).text_color(t.dim).child("›")] : []),
      chip(row),
    ]))));
}

function graph(m, t, color, inspect) {
  const rows = pipeline(m);

  const width = Math.max(ROOT, Math.max(...rows.map((r) => r.nodes.length)) * X);
  const height = rows.length * Y;
  const chart = div().relative().w(width).h(height).flex_none();
  const positions = rows.map((row, i) => row.nodes.map((_, j) => ({
    x: (width - row.nodes.length * X) / 2 + (X - W) / 2 + j * X,
    y: i * Y + 20,
  })));
  for (let i = 1; i < rows.length; i++) {
    const rework = rows[i].rework;
    const edge = PathBuilder.stroke(1);
    if (rework) edge.dash_array([4, 3]);
    const mid = positions[i][0].y - 8;
    const center = width / 2;
    const above = positions[i - 1];
    const below = positions[i];
    for (const { x, y } of above) edge.move_to(x + W / 2, y + H).line_to(x + W / 2, mid);
    const left = Math.min(above[0].x, below[0].x) + W / 2;
    const right = Math.max(above.at(-1).x, below.at(-1).x) + W / 2;
    if (left !== right) edge.move_to(left, mid).line_to(right, mid);
    for (const { x, y } of below) edge.move_to(x + W / 2, mid).line_to(x + W / 2, y);
    const arrow = PathBuilder.stroke(1);
    for (const { x, y } of below) {
      const end = x + W / 2;
      arrow.move_to(end - 3, y - 3).line_to(end, y).line_to(end + 3, y - 3);
    }
    chart.child(div().absolute().left(0).top(0).size_full().child(window.paint_path(edge.build(), rework ? t.blocked : t.border)));
    chart.child(div().absolute().left(0).top(0).size_full().child(window.paint_path(arrow.build(), rework ? t.blocked : t.border)));
    if (rework) chart.child(div().absolute().left(center + 8).top(mid - 10).text_size(10).text_color(t.blocked).child("rework"));
  }
  rows.forEach((row, i) => {
    chart.child(div().absolute().left(8).top(i * Y).text_color(t.dim).text_size(9).child(row.name));
    row.nodes.forEach(({ task, label, status }, j) => {
      const { x, y } = positions[i][j];
      chart.child(v_flex().absolute().left(x).top(y).w(W).h(H).p(5).gap(1).overflow_hidden()
        .rounded(6).border_1().border_color(color(t, status)).bg(t.surface)
        .child(div().min_w(0).truncate().font_medium().child(label))
        .child(div().text_size(10).text_color(color(t, status)).child(status === "queued" && !task ? "waiting" : status))
        .when(Boolean(task), (d) => d.id(`node-${task.id}`).cursor_pointer().on_click((_e, cx) => inspect(cx, task))));
    });
  });
  return div().id("mission-graph").overflow_x_scrollbar().child(chart);
}

export default class Dbot extends View {
  init(_props, cx) {
    this.data = null;
    this.down = null;
    this.selected = null;
    this.tab = TABS[1];
    this.view = "active";
    this.open = null;
    this.tail = null;
    this.edit = null;
    this.input = null;
    this.picking = null;
    this.models = null;
    this.listening = false;
    this.placing = false;
    if (!checking()) {
      this.subscribe(cx);
      this.listen(cx);
      if (where(layout()) === "root") this.place(cx, "right", true); // first dock is full height over the top bar
    }
  }
  // Palette entries `dbot.place-<right|left|bottom|sidebar>` (mod.json) arrive here.
  listen(cx) {
    this.commands = cx.spawn(async (cx) => {
      for (;;) {
        const c = await nextCommand();
        const id = c.startsWith("place-") ? c.slice(6) : null;
        if (PLACES.some((p) => p.id === id)) this.place(cx, id);
      }
    });
  }
  // Rewrites this layout's tree, so herdr-app saves it and the spot survives reloads and restarts.
  place(cx, id, quiet = false) {
    try {
      run("layout.set", { layout: move(layout(), id) });
    } catch (e) {
      notify({ title: "Dbot 위치를 옮기지 못했어요", body: String(e?.message ?? e), level: quiet ? "warn" : "error" });
    }
    this.placing = false;
    cx.notify();
  }
  subscribe(cx) {
    if (this.listening) return;
    this.listening = true;
    this.subscription = cx.spawn(async (cx) => {
      let revision;
      let backoff = 1000;
      for (;;) {
        try {
          const r = await exec("dbot", revision ? ["panel", revision] : ["panel"], { timeout: 600000 });
          if (r.code !== 0) throw new Error(firstLine(r.stderr) || `dbot exited ${r.code}`);
          if (!r.stdout) continue; // renew expiring exec lease
          const next = JSON.parse(r.stdout);
          this.data = next.data;
          this.stateDir = next.state;
          revision = next.revision;
          this.down = null;
          backoff = 1000;
          cx.notify();
        } catch (e) {
          // Engine restarted or gone: show it, then retry with a fresh snapshot.
          this.down = String(e?.message ?? e);
          revision = undefined;
          cx.notify();
          await cx.sleep(backoff);
          backoff = Math.min(backoff * 2, 30000);
        }
      }
    });
  }

  act(cx, ...args) {
    cx.spawn(async (cx) => {
      try {
        const r = await exec("dbot", args.map(String), { timeout: 30000 });
        if (r.code !== 0) throw new Error(firstLine(r.stderr) || `dbot exited ${r.code}`);
        this.subscribe(cx);
      } catch (e) {
        notify({ title: `dbot ${args[0]} failed`, body: String(e?.message ?? e), level: "error" });
      }
    });
  }

  // The omp model selectors the engine offers (`dbot models`), fetched once per open mod.
  loadModels(cx) {
    if (this.models) return;
    this.models = [];
    cx.spawn(async (cx) => {
      try {
        const r = await exec("dbot", ["models"], { timeout: 40000 });
        if (r.code !== 0) throw new Error(firstLine(r.stderr) || `dbot exited ${r.code}`);
        this.models = r.stdout.split("\n").filter(Boolean);
      } catch (e) {
        this.models = null;
        notify({ title: "dbot models failed", body: String(e?.message ?? e), level: "error" });
      }
      cx.notify();
    });
  }

  // Settings section: the worker and reviewer agent/model rows (`dbot worker`, `dbot reviewer`).
  settings(t) {
    return v_flex().border_b(1).border_color(t.border)
      .child(div().px(10).pt(5).text_size(11).font_semibold().child("Settings"))
      .child(this.setting(t, "worker", "Worker"))
      .child(this.setting(t, "reviewer", "Reviewer"));
  }

  setting(t, key, label) {
    const r = this.data?.[key];
    if (!r) return null;
    const open = this.picking === key;
    const models = r.agent === "omp" ? this.models ?? [] : r.agent === "claude" ? ["opus", "sonnet", "haiku"] : [];
    const set = (agent, model) => (cx) => this.act(cx, key, agent, ...(model ? ["--model", model] : []));
    return v_flex().px(10).py(5).gap(4).text_size(11)
      .child(h_flex().gap(6).items_center()
        .child(div().flex_1().truncate().text_color(t.muted).child(`${label} · ${r.agent} ${r.model || "(default model)"}`))
        .child(this.button(t, `${key}-toggle`, open ? "닫기" : "변경", (cx) => { this.picking = open ? null : key; if (this.picking) this.loadModels(cx); cx.notify(); })))
      .when(open, (d) => d
        .child(h_flex().gap(5).flex_wrap().children((r.agents ?? []).map((a) => this.button(t, `${key}-agent-${a}`, a, set(a), a === r.agent ? t.accent : t.muted))))
        .when(models.length > 0, (d) => d.child(h_flex().id(`${key}-models`).gap(5).flex_wrap().max_h(90).overflow_y_scrollbar()
          .children(models.map((m) => this.button(t, `${key}-model-${m}`, m, set(r.agent, m), m === r.model ? t.accent : t.muted))))));
  }

  close() {
    this.subscription?.cancel();
    this.commands?.cancel();
    this.input?.release();
  }

  clearEdit() {
    this.input?.release();
    this.input = null;
    this.edit = null;
  }

  begin(cx, command, id) {
    this.clearEdit();
    this.edit = { command, id };
    if (command !== "cancel") {
      this.input = InputState.new({ placeholder: command === "reject" ? "What should change? (optional)" : "Write an answer" });
      this.input.focus();
    }
    cx.notify();
  }

  focus(addr) {
    if (panes().some((p) => p.terminal === addr)) run("pane.focus", { terminal: addr });
    else run("terminal.peek", { terminal: addr });
  }

  showTask(cx, m, task) {
    this.tab = TABS[2];
    this.tail = null;
    this.open = task.id;
    cx.notify();
    cx.spawn(async (cx) => {
      const saved = this.stateDir && `${this.stateDir}/missions/${m.id}/tasks/${task.id}/tail.txt`;
      let text = saved ? await readTextFile(saved).catch(() => null) : null;
      if (!text) {
        const result = await (task.terminal ? hc(["read", task.terminal]) : task.session != null ? exec("dbot", ["tail", String(task.session)]) : null)?.catch(() => null);
        if (result?.code === 0) text = result.stdout;
      }
      if (this.selected === m.id && this.open === task.id) {
        this.tail = (text ?? "").replace(ANSI, "").split("\n").filter((l) => l.trim()).slice(-12);
        cx.notify();
      }
    });
  }

  button(t, id, label, onClick, accent = t.foreground) {
    return div().id(id).flex_none().px(8).py(4).rounded(5).border_1().border_color(t.input)
      .text_size(11).text_color(accent).cursor_pointer().hover((s) => s.bg(t.hover))
      .on_click((_e, cx) => { cx.stop_propagation(); onClick(cx); }).child(label);
  }

  badge(t, m) {
    const phase = m.cancelled ? "cancelled" : m.phase;
    return div().flex_none().text_size(10).px(5).py(2).rounded(4).bg(t.raised)
      .text_color(statusColor(t, phase)).child(`${phase.replace("_", " ")} / r${m.round}`);
  }

  select(cx, id) {
    this.selected = id;
    this.tab = TABS[1];
    this.open = this.tail = null;
    this.clearEdit();
    cx.notify();
  }

  missionRow(t, m, archived = false) {
    const done = finished(m);
    return v_flex().id(`mission-${m.id}`).p(8).gap(6).rounded(6).cursor_pointer()
      .border_1().border_color(t.border).bg(t.surface).hover((s) => s.bg(t.hover))
      .on_click((_e, cx) => this.select(cx, m.id))
      .child(h_flex().gap(8).items_center()
        .child(div().flex_none().text_color(t.dim).child(`#${m.id}`))
        .child(div().flex_1().min_w(0).font_medium().truncate().child(firstLine(m.title)))
        .child(this.badge(t, m))
        .child(div().flex_none().text_color(t.accent).child(progress(m)))
        .when(archived, (d) => d.child(div().flex_none().text_size(10).text_color(t.dim).child(finishedAt(m.finished))))
        .when(done && !archived, (d) => d.child(this.button(t, `remove-${m.id}`, "×", (cx) => this.act(cx, "remove", m.id), t.dim))))
      .when(Boolean(m.origin), (d) => d.child(div().text_size(10).text_color(t.dim).truncate().child(`from ${(this.data?.sessions ?? []).find((s) => s.id === m.origin)?.harness ?? "session"}:${m.origin.slice(0, 8)}`)))
      .when(!done && !archived, (d) => d.child(compactGraph(m, t)));
  }

  actions(t, m) {
    const tasks = m.tasks ?? [];
    const retryable = (task, i) => TROUBLE.has(task.status) && task.round === m.round &&
      (["failed", "blocked"].includes(m.phase) || m.phase === (task.role === "planner" ? "plan" : task.role.startsWith("qa_") ? "qa" : task.role)) &&
      !tasks.slice(i + 1).some((next) => next.round === task.round && next.role === task.role && next.slice === task.slice);
    return h_flex().flex_wrap().gap(5)
      .when(m.phase === "plan_review", (el) => el
        .child(this.button(t, "approve", "Approve plan", (cx) => this.act(cx, "approve", m.id), t.accent))
        .child(this.button(t, "reject", "Reject…", (cx) => this.begin(cx, "reject", m.id))))
      .when(live(m), (el) => el
        .child(this.button(t, "cancel", "Cancel…", (cx) => this.begin(cx, "cancel", m.id), t.blocked))
        .children(tasks.flatMap((task, i) => [
          ...(retryable(task, i) ? [this.button(t, `retry-${task.id}`, `Retry #${task.id}`, (cx) => this.act(cx, "retry", task.id))] : []),
          ...(retryable(task, i) && task.usage_limit ? [this.button(t, `switch-${task.id}`, `모델 바꿔 재시도 #${task.id}`, (cx) => this.begin(cx, "switch", task.id), t.accent)] : []),
          ...(task.ask ? [this.button(t, `answer-${task.id}`, `Answer #${task.id}…`, (cx) => this.begin(cx, "answer", task.id), t.accent)] : []),
        ])));
  }

  editor(t, m) {
    const { command, id } = this.edit;
    const task = m.tasks?.find((task) => task.id === id);
    if (command === "switch") return this.switcher(t, task);
    const title = { reject: "Send the plan back", answer: task?.ask, cancel: "Stop all workers in this mission?" }[command];
    return v_flex().p(8).gap(6).rounded(6).bg(t.raised)
      .child(div().child(title ?? "Question no longer pending"))
      .when(Boolean(this.input), (d) => d.child(Input.new(this.input)))
      .child(h_flex().gap(6)
        .child(this.button(t, "submit-action", { reject: "Reject plan", answer: "Send answer", cancel: "Stop workers" }[command], (cx) => {
          const text = this.input?.value().trim() ?? "";
          if (command === "answer" && (!task?.ask || !text)) return;
          this.clearEdit();
          this.act(cx, command, id, ...(command !== "cancel" ? ["--", text] : []));
          cx.notify();
        }, t.accent))
        .child(this.button(t, "dismiss-action", "Back", (cx) => { this.clearEdit(); cx.notify(); })));
  }

  // Usage limit hit: pick another agent/model (same list as `dbot usage`, best first) and retry on it.
  switcher(t, task) {
    const limit = task?.usage_limit;
    const alts = limit?.alternatives ?? [];
    const left = (ms) => (ms ? ` · resets ${finishedAt(ms)}` : "");
    return v_flex().p(8).gap(6).rounded(6).bg(t.raised)
      .child(div().child(limit ? `${limit.provider} usage limit hit (${limit.model || limit.agent})${limit.resets ? `, resets ${limit.resets}` : ""}` : "No usage limit on this task"))
      .when(limit && !alts.length, (d) => d.child(div().text_color(t.muted).child("No other agent/model has headroom now; retry after the reset.")))
      .children(alts.map((a, i) => this.button(t, `alt-${task.id}-${i}`, `${a.agent}${a.model ? ` ${a.model}` : ""} · ${Math.round(a.used)}% used${left(a.resets_at)}`, (cx) => {
        this.clearEdit();
        this.act(cx, "retry", task.id, "--agent", a.agent, ...(a.model ? ["--model", a.model] : []));
        cx.notify();
      }, t.accent)))
      .child(h_flex().gap(6).child(this.button(t, "dismiss-action", "Back", (cx) => { this.clearEdit(); cx.notify(); })));
  }

  checklist(t, m) {
    if (!m.todos?.length) return div().text_color(t.dim).child("Checklist appears once the plan is ready.");
    return v_flex().gap(5).children(m.todos.map((todo) => h_flex().gap(8).p(7).rounded(6).bg(t.surface)
      .child(div().flex_none().text_color(todo.done ? t.done : t.dim).child(todo.done ? "☑" : "□"))
      .child(div().flex_1().min_w(0).text_color(todo.done ? t.muted : t.foreground).when(todo.done, (d) => d.line_through()).child(todo.text))
      .child(div().flex_none().text_size(10).text_color(t.dim).child(`#${todo.id}`))));
  }

  log(t, m) {
    const tasks = m.tasks ?? [];
    if (!tasks.length) return div().text_color(t.dim).child("No worker activity yet.");
    return v_flex().gap(6).children([...tasks].reverse().map((task) => {
      const open = this.open === task.id;
      const term = task.terminal && terminals().find((x) => x.state === "live" && x.name === task.terminal);
      const summary = firstLine(task.reason || task.result?.summary || task.ask);
      return v_flex().gap(4).p(7).rounded(6).bg(t.surface)
        .child(h_flex().id(`task-${task.id}`).gap(6).items_center().cursor_pointer()
          .on_click((_e, cx) => {
            if (open) { this.open = null; cx.notify(); }
            else this.showTask(cx, m, task);
          })
          .child(div().flex_1().child(`${open ? "▾" : "▸"} #${task.id} ${task.role.replace("_", " ")} / r${task.round}`))
          .child(div().text_color(statusColor(t, task.status)).child(task.status))
          .when(Boolean(term), (d) => d.child(this.button(t, `term-${task.id}`, "↗", () => this.focus(term.address)))))
        .when(Boolean(summary), (d) => d.child(div().text_color(TROUBLE.has(task.status) ? t.blocked : t.muted)
          .when(!open, (e) => e.truncate()).child(summary)))
        .when(open, (d) => d.child(v_flex().p(6).gap(2).rounded(4).bg(t.raised).text_size(11)
          .when(Boolean(task.ask), (e) => e.child(div().text_color(t.accent).child(`Asks: ${task.ask}`)))
          .children((task.result?.blockers ?? []).map((reason) => div().text_color(t.blocked).child(reason)))
          .child(div().text_color(t.dim).child(task.terminal ? `terminal ${task.terminal}` : task.session != null ? `${task.backend ?? ""} session ${task.session}` : "No session"))
          .children((this.tail ?? ["Loading…"]).map((line) => div().font_family("monospace").text_color(t.foreground).truncate().child(line)))));
    }));
  }

  detail(t, m, archived = false) {
    const content = this.tab === TABS[1] ? graph(m, t, statusColor, (cx, task) => this.showTask(cx, m, task)) :
      this.tab === TABS[2] ? this.log(t, m) : this.checklist(t, m);
    return v_flex().id("mission-detail").flex_1().min_h(0).overflow_y_scrollbar().p(8).gap(9)
      .child(h_flex().gap(6).items_center()
        .child(this.button(t, "back", "‹ Missions", (cx) => this.select(cx, null)))
        .child(div().flex_1().text_color(t.dim).child(archived ? `HISTORY #${m.id}` : `MISSION #${m.id}`))
        .child(this.badge(t, m)))
      .child(div().text_size(16).font_semibold().child(firstLine(m.title)))
      .when(!archived, (d) => d.child(this.actions(t, m)))
      .when(Boolean(this.edit) && !archived, (d) => d.child(this.editor(t, m)))
      .child(h_flex().gap(5).items_center().border_b(1).border_color(t.border).pb(7)
        .children(TABS.map((tab) => this.button(t, `tab-${tab}`, tab, (cx) => { this.tab = tab; cx.notify(); }, this.tab === tab ? t.accent : t.muted)))
        .child(div().flex_1().text_right().text_color(t.dim).child(progress(m))))
      .child(content);
  }

  render() {
    const t = theme();
    const active = [...(this.data?.missions ?? [])].sort((a, b) => live(b) - live(a) || b.id - a.id);
    const history = this.data?.history ?? [];
    const open = active.find((m) => m.id === this.selected);
    const archived = open ? null : history.find((m) => m.id === this.selected);
    const shown = this.view === "history" ? history : active;
    const tab = (view, label, count) => this.button(t, `view-${view}`, `${label} ${count}`, (cx) => { this.view = view; cx.notify(); }, this.view === view ? t.accent : t.muted);
    return v_flex().id("root").size_full().bg(t.chrome).text_color(t.foreground).text_size(12)
      .child(h_flex().h(34).px(10).gap(7).items_center().border_b(1).border_color(t.border)
        .child(div().flex_1().font_semibold().child("Dbot"))
        .child(this.button(t, "place-toggle", "위치", (cx) => { this.placing = !this.placing; cx.notify(); }, this.placing ? t.accent : t.muted))
        .child(div().text_color(t.dim).child(this.data?.backend ?? ""))
        .child(div().size(7).rounded(4).bg(this.down ? t.blocked : this.data ? t.done : t.dim)))
      .when(this.placing, (d) => d.child(h_flex().px(10).py(5).gap(5).flex_wrap().border_b(1).border_color(t.border).text_size(11)
        .children(PLACES.map((p) => this.button(t, `place-${p.id}`, p.label, (cx) => this.place(cx, p.id), where(layout()) === p.id ? t.accent : t.muted)))))
      .when(Boolean(this.data?.worker || this.data?.reviewer), (d) => d.child(this.settings(t)))
      .when((this.data?.sessions ?? []).length > 0, (d) => d.child(v_flex().px(10).py(5).gap(2).border_b(1).border_color(t.border).text_size(11).text_color(t.muted)
        .children(this.data.sessions.map((s) => div().truncate().child(`dbot mode · ${s.harness} ${s.id.slice(0, 8)} · ${s.runs} active run${s.runs === 1 ? "" : "s"} · ${s.cwd}`)))))
      .when(Boolean(this.down), (d) => d.child(v_flex().p(8).gap(6).text_color(t.blocked)
        .child(div().child(this.down))
        .child(div().text_color(t.muted).child("Reconnecting automatically…"))
        .child(h_flex().gap(6)
          .child(this.button(t, "start", "Start engine", (cx) => this.act(cx, "status"))))))
      .child(open || archived ? this.detail(t, open ?? archived, !open) : v_flex().id("missions").flex_1().min_h(0).p(8).gap(6).overflow_y_scrollbar()
        .child(h_flex().gap(5).items_center()
          .child(tab("active", "진행", active.length))
          .child(tab("history", "기록", history.length)))
        .children(shown.map((m) => this.missionRow(t, m, this.view === "history")))
        .when(!shown.length, (d) => d.child(div().text_color(t.muted).child(this.view === "history" ? (this.data ? "기록이 없어요." : "Connecting…") : this.data ? "Start a mission with dbot mission create." : this.down ? "Engine disconnected." : "Connecting…"))));
  }
}
