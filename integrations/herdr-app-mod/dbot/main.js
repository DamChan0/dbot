import { PathBuilder, View, div } from "gpui-kit";
import { Input, InputState, v_flex, h_flex } from "gpui-base";
import { exec, hc, run, theme, terminals, panes, spaces, notify, readTextFile, checking, layout, nextCommand } from "herdr";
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

const W = 100, X = 108, ROOT = 314, COLS = 3;
const LABEL = { planner: "Plan", recon: "Recon", impl: "Impl", qa_verify: "Tests", qa_review: "Review", qa_ui: "UI check" };
const QA = ["qa_verify", "qa_review", "qa_ui"];
const PURPOSE = {
  planner: "목표를 슬라이스와 검증 기준으로 나눠 작업 계획을 세워요.",
  review: "계획을 사람이 검토하고 승인 또는 반려해요.",
  recon: "구현 전에 관련 코드와 제약을 조사해요.",
  impl: "담당한 작업의 코드를 작성해요.",
  qa_verify: "빌드와 테스트를 돌려 동작을 검증해요.",
  qa_review: "변경된 코드의 품질과 위험을 리뷰해요.",
  qa_ui: "화면에서 UI 동작을 직접 확인해요.",
};
const STAGE_KO = { Plan: "작업 계획", Review: "계획 승인", Recon: "코드 조사", Impl: "슬라이스 구현", QA: "테스트·리뷰" };
const empty = (label, role, slice) => ({ label, role, slice, status: "queued" });
const statusText = (s) => (s === "queued" ? "대기 중" : s);
const clip = (s, n) => (s.length > n ? `${s.slice(0, n - 1)}…` : s);
// First real sentence: skips blank lines, markdown headings/rules and @file references (files are never read).
const gist = (s, n = 240) => clip((s ?? "").split("\n")
  .map((l) => l.trim().replace(/^(?:[-*>]\s+|\d+[.)]\s+)/, "").replace(/\*\*|`/g, ""))
  .find((l) => l && !/^[#@]/.test(l) && !/^[-=_*]{3,}$/.test(l)) ?? "", n);
// The plan's own goal (latest successful planner summary); the title may be just an @spec path.
const objective = (m) => {
  const plan = [...(m.tasks ?? [])].reverse().find((task) => task.role === "planner" && task.result?.status === "done" && gist(task.result.summary));
  return gist(plan?.result.summary, 200) || gist(m.title, 200) || gist(m.todos?.[0]?.text, 200) || "계획 수립 대기 중";
};
const heading = (m) => (/^@/.test(firstLine(m.title)) ? objective(m) : firstLine(m.title));
// Conservative wrapped-line estimate so every node box fits its full name.
function lineCount(text, px) {
  let lines = 1, used = 0;
  for (const word of text.split(" ")) {
    const w = [...word].reduce((a, c) => a + (c.charCodeAt(0) > 0x2e80 ? 11.5 : 6.6), 0);
    if (used && used + 3.5 + w > px) { lines++; used = 0; }
    if (w > px) { lines += Math.floor(w / px); used = w % px; }
    else used += (used ? 3.5 : 0) + w;
  }
  return lines;
}
const nodeHeight = (n) => Math.max(46, 30 + 18 * lineCount(n.label, W - 14));

function pipeline(m) {
  const tasks = m.tasks ?? [];
  const same = (a, b) => a.round === b.round && a.role === b.role && a.slice === b.slice;
  const node = (task, label) => {
    const at = tasks.indexOf(task);
    return {
      task, label, role: task.role, slice: task.slice, status: task.status,
      attempt: tasks.filter((o, k) => k <= at && same(o, task)).length,
      old: tasks.some((o, k) => k > at && same(o, task)),
    };
  };
  const role = (r) => tasks.filter((task) => task.role === r).map((task) => node(task, LABEL[r]));
  const stage = (name, nodes = [], rework = false, short = name, fallback = "") => ({
    name, short, rework,
    nodes: (nodes.length ? nodes : [empty(short, fallback)]).map((n, j) => ({ ...n, key: n.task ? `t${n.task.id}` : `${name}:${j}` })),
  });
  const rows = [];
  if (m.kind !== "solo") {
    const plans = role("planner");
    rows.push(stage("PLAN", plans.map((p, i) => i === plans.length - 1 || p.status !== "done" ? p : { ...p, status: "rejected" }), false, "Plan", "planner"));
    const progress = m.phase === "plan_review" ? "running" : tasks.some((t) => t.role === "recon") ? "done" : "queued";
    rows.push(stage("PLAN REVIEW", [{ label: "Plan review", role: "review", status: progress }], false, "Review"));
    rows.push(stage("RECON", role("recon"), false, "Recon", "recon"));
  }
  for (let round = 0; round <= m.round; round++) {
    const impl = tasks.filter((task) => task.role === "impl" && task.round === round);
    const qa = tasks.filter((task) => QA.includes(task.role) && task.round === round);
    const implNodes = impl.map((task) => node(task, m.slices?.[task.slice]?.name ?? "Impl"));
    if (round === 0) {
      (m.slices ?? []).forEach((slice, index) => {
        if (!impl.some((task) => task.slice === index)) implNodes.push(empty(slice.name, "impl", index));
      });
    }
    rows.push(stage(`IMPLEMENTATION  /  R${round}`, implNodes, round > 0, "Impl", "impl"));
    if (m.kind !== "solo" || qa.length) {
      const qaNodes = qa.map((task) => node(task, LABEL[task.role]));
      for (const role of QA) {
        if ((role !== "qa_ui" || m.ui_change) && !qa.some((task) => task.role === role)) {
          qaNodes.push(empty(LABEL[role], role));
        }
      }
      rows.push(stage(`QUALITY  /  R${round}`, qaNodes, false, "QA"));
    }
  }
  return rows;
}

const stageNodes = (rows) => rows.flatMap((row) => row.nodes.map((node) => ({ node, row })));

// What the mission is doing now: running, else a live failure, else the next waiting step, else the last step.
const current = (flat) => flat.find(({ node }) => node.status === "running") ??
  flat.find(({ node }) => TROUBLE.has(node.status) && !node.old) ??
  flat.find(({ node }) => node.status === "queued") ?? flat.at(-1);

// One-line "now" text for the mission list: real running names, else queued slice names (never invented progress).
function nowText(m) {
  const nodes = stageNodes(pipeline(m)).map((x) => x.node);
  const run = nodes.filter((n) => n.status === "running");
  if (run.length) return `진행 · ${run.map((n) => n.label).join(" · ")}`;
  if (m.phase === "plan_review") return "계획 승인 대기";
  const wait = nodes.filter((n) => n.status === "queued" && n.role === "impl" && n.slice != null);
  return wait.length ? `대기 · ${wait.map((n) => n.label).join(" · ")}` : "";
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

function graph(m, t, color, rows, selKey, pick) {
  const width = Math.max(ROOT, Math.min(COLS, Math.max(...rows.map((r) => r.nodes.length))) * X);
  // Stages with more than COLS steps wrap onto further lines so every full name stays inside the panel.
  const tops = [0];
  const positions = rows.map((row, i) => {
    const cols = Math.min(COLS, row.nodes.length);
    const lines = Math.ceil(row.nodes.length / cols);
    const line = (k) => row.nodes.slice(k * cols, (k + 1) * cols);
    let y = tops[i] + 20;
    const out = [];
    for (let k = 0; k < lines; k++) {
      const h = Math.max(...line(k).map(nodeHeight));
      line(k).forEach((_, c) => out.push({ x: (width - line(k).length * X) / 2 + (X - W) / 2 + c * X, y, h, k }));
      y += h + 8;
    }
    tops.push(y - 8 + 14);
    return out;
  });
  const chart = div().relative().w(width).h(tops.at(-1)).flex_none();
  for (let i = 1; i < rows.length; i++) {
    const rework = rows[i].rework;
    const edge = PathBuilder.stroke(1);
    if (rework) edge.dash_array([4, 3]);
    const above = positions[i - 1].filter((p) => p.k === positions[i - 1].at(-1).k); // last line of the stage above
    const below = positions[i].filter((p) => p.k === 0);
    const mid = below[0].y - 8;
    const center = width / 2;
    for (const { x, y, h } of above) edge.move_to(x + W / 2, y + h).line_to(x + W / 2, mid);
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
    chart.child(div().absolute().left(8).top(tops[i]).text_color(t.dim).text_size(9).child(`${row.name} · ${STAGE_KO[row.short]}`));
    row.nodes.forEach(({ key, label, status }, j) => {
      const { x, y, h } = positions[i][j];
      const picked = key === selKey;
      chart.child(v_flex().absolute().left(x).top(y).w(W).h(h).p(5).gap(2)
        .rounded(6).border_1().border_color(picked ? t.accent : color(t, status)).bg(picked ? t.raised : t.surface)
        .child(div().w_full().min_w(0).text_size(11).font_medium().child(label))
        .child(div().text_size(10).text_color(color(t, status)).child(statusText(status)))
        .id(`node-${i}-${j}`).cursor_pointer().on_click((_e, cx) => pick(cx, key)));
    });
  });
  return div().id("mission-graph").overflow_x_scrollbar().child(chart);
}

export default class Dbot extends View {
  init(_props, cx) {
    this.data = null;
    this.down = null;
    this.selected = null;
    this.node = null;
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
      notify({ title: "Dbot 위치를 옮기지 못했어요", body: String(e?.message ?? e), level: quiet ? "warning" : "error" });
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
    return v_flex().w_full().min_w(0).flex_none().border_b(1).border_color(t.border)
      .child(div().px(10).pt(5).text_size(11).font_semibold().child("Settings"))
      .child(this.setting(t, "worker", "Worker"))
      .child(this.setting(t, "reviewer", "Reviewer"));
  }

  // Always rendered: before the first snapshot (or on an engine without worker/reviewer) the row
  // still offers the pickers, with the stock agent names.
  setting(t, key, label) {
    const r = this.data?.[key] ?? { agent: "", model: "", agents: ["omp", "claude", "codex"] };
    const open = this.picking === key;
    const loading = r.agent === "omp" && this.models?.length === 0;
    const models = r.agent === "omp" ? this.models ?? [] : r.agent === "claude" ? ["opus", "sonnet", "haiku"] : [];
    const set = (agent, model) => (cx) => this.act(cx, key, agent, ...(model ? ["--model", model] : []));
    return v_flex().w_full().min_w(0).px(10).py(5).gap(4).text_size(11)
      .child(h_flex().w_full().min_w(0).gap(6).items_center()
        .child(div().flex_1().min_w(0).truncate().text_color(t.muted).child(`${label} · ${r.agent ? `${r.agent} ${r.model || "(default model)"}` : this.data ? "—" : "연결 중…"}`))
        .child(this.button(t, `${key}-toggle`, open ? "닫기" : "변경", (cx) => { this.picking = open ? null : key; if (this.picking) this.loadModels(cx); cx.notify(); })))
      .when(open, (d) => d
        .child(h_flex().w_full().min_w(0).gap(5).flex_wrap().children((r.agents ?? []).map((a) => this.button(t, `${key}-agent-${a}`, a, set(a), a === r.agent ? t.accent : t.muted))))
        .when(loading, (d) => d.child(div().text_color(t.dim).child("모델 목록 불러오는 중…")))
        .when(models.length > 0, (d) => d.child(v_flex().id(`${key}-models`).w_full().min_w(0).h(180).gap(3).overflow_y_scrollbar()
          .children(models.map((m) => this.button(t, `${key}-model-${m}`, m, set(r.agent, m), m === r.model ? t.accent : t.muted).w_full().min_w(0).truncate())))));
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

  // Herdr terminal of a dbot-mode session: the one live terminal whose own label names the session
  // (omp: `omp.session_file` = …_<id>.jsonl), read straight from terminals(), shells included.
  // Never title/cwd or any fuzzy match; null when none or several qualify.
  sessionTerminal(s) {
    if (!s.id) return null;
    const named = (v) => typeof v === "string" && (v.endsWith(`_${s.id}.jsonl`) || v.endsWith(`/${s.id}.jsonl`));
    const hit = terminals().filter((x) => x.state === "live" && named(x.labels?.["omp.session_file"]));
    return hit.length === 1 ? hit[0].address : null;
  }

  // Name click: switch to the originating session's pane (any space/tab, no new terminal); otherwise
  // say why and fall back to the mission detail.
  goOrigin(cx, m) {
    const fail = (body) => {
      notify({ title: "원래 세션으로 이동하지 못했어요", body, level: "warning" });
      if (this.selected !== m.id) this.select(cx, m.id);
    };
    const s = m.origin && (this.data?.sessions ?? []).find((x) => x.id === m.origin);
    if (!m.origin) return fail("이 미션은 에이전트 세션에서 시작되지 않았어요. 상세와 로그는 그대로 볼 수 있어요.");
    if (!s) return fail("시작한 세션이 이미 종료됐어요. 상세와 로그는 그대로 볼 수 있어요.");
    try {
      const addr = this.sessionTerminal(s);
      const p = addr && panes().find((x) => x.terminal === addr);
      const space = p && spaces().find((x) => x.tabs.some((t) => t.id === p.tab));
      if (!p || !space) return fail("Herdr에서 이 세션의 터미널을 정확히 찾지 못했어요(연결 불가 또는 중복). 상세와 로그는 그대로 볼 수 있어요.");
      run("space.select", { id: space.id });
      run("tab.select", { id: p.tab });
      run("pane.focus", { pane: p.pane });
    } catch (e) {
      fail(String(e?.message ?? e));
    }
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
    this.open = this.tail = this.node = null;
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
        .child(div().id(`name-${m.id}`).flex_1().min_w(0).font_medium().truncate().cursor_pointer().hover((s) => s.text_color(t.accent))
          .on_click((_e, cx) => { cx.stop_propagation(); this.goOrigin(cx, m); }).child(heading(m)))
        .child(this.badge(t, m))
        .child(div().flex_none().text_color(t.accent).child(progress(m)))
        .when(archived, (d) => d.child(div().flex_none().text_size(10).text_color(t.dim).child(finishedAt(m.finished))))
        .when(done && !archived, (d) => d.child(this.button(t, `remove-${m.id}`, "×", (cx) => this.act(cx, "remove", m.id), t.dim))))
      .when(Boolean(m.origin), (d) => d.child(div().text_size(10).text_color(t.dim).truncate().child(`from ${(this.data?.sessions ?? []).find((s) => s.id === m.origin)?.harness ?? "session"}:${m.origin.slice(0, 8)}`)))
      .when(!done && !archived, (d) => d.child(compactGraph(m, t))
        .when(Boolean(nowText(m)), (e) => e.child(div().w_full().min_w(0).text_size(10).text_color(t.muted).child(nowText(m)))));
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
      const summary = gist(task.reason || task.result?.summary || task.ask, 400);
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

  // Graph tab: plan objective + details of the selected (default: current) step, then the pipeline graph.
  graphTab(t, m) {
    const rows = pipeline(m);
    const flat = stageNodes(rows);
    const now = current(flat);
    const sel = (this.node?.mid === m.id && flat.find(({ node }) => node.key === this.node.key)) || now;
    const pick = (cx, key) => { this.node = { mid: m.id, key }; cx.notify(); };
    return v_flex().w_full().min_w(0).gap(8)
      .child(this.brief(t, m, flat, sel, now, pick))
      .child(graph(m, t, statusColor, rows, sel.node.key, pick));
  }

  brief(t, m, flat, sel, now, pick) {
    const { node: n, row } = sel;
    const task = n.task;
    const slice = n.slice != null ? m.slices?.[n.slice] : null;
    const names = (list) => (list ?? []).map((i) => m.slices?.[i]?.name ?? `#${i}`).join(", ");
    const files = slice?.files ?? [];
    const why = (() => {
      if (n.role === "review") return { queued: "계획이 완성되면 승인 단계가 열려요.", running: "승인 또는 반려를 기다리는 중이에요 (위 버튼).", done: "승인되어 조사 단계로 넘어갔어요." }[n.status];
      if (n.status !== "queued") return "";
      if (finished(m)) return "시작하지 못하고 끝났어요.";
      if (task) return "시작 대기 중이에요.";
      if (slice?.deps?.length) return `선행 ${names(slice.deps)} 완료 후 시작해요.`;
      return { planner: "미션이 시작되면 계획을 세워요.", recon: "계획 승인 후 시작해요.", impl: "계획 승인과 조사 후 시작해요." }[n.role] ?? "구현이 끝나면 실행해요.";
    })();
    const field = (label, text, color = t.muted) => div().w_full().min_w(0).text_size(11).text_color(color).child(`${label} ${text}`);
    const summary = gist(task?.result?.summary, 280);
    const reason = gist(task?.reason, 200);
    const planner = [...(m.tasks ?? [])].reverse().find((x) => x.role === "planner");
    const logTask = task ?? (n.role === "review" ? planner : null);
    return v_flex().w_full().min_w(0).p(8).gap(5).rounded(6).bg(t.surface)
      .when(objective(m) !== heading(m), (d) => d.child(field("목표", objective(m), t.foreground).font_medium())
        .child(div().w_full().h(1).bg(t.border)))
      .child(h_flex().w_full().min_w(0).gap(6).items_start()
        .child(div().flex_1().min_w(0).font_semibold().child(n.label))
        .child(div().flex_none().text_size(10).text_color(statusColor(t, n.status)).child(statusText(n.status)))
        .child(div().flex_none().text_size(10).text_color(t.dim).child(task ? `#${task.id}${n.attempt > 1 ? ` · 시도 ${n.attempt}` : ""}` : row.short)))
      .child(field("역할", PURPOSE[n.role] ?? STAGE_KO[row.short]))
      .when(Boolean(summary), (d) => d.child(field("요약", summary, t.foreground)))
      .when(files.length > 0, (d) => d.child(field("파일", `${files.slice(0, 4).join(", ")}${files.length > 4 ? ` 외 ${files.length - 4}개` : ""}`)))
      .when(Boolean(slice?.deps?.length), (d) => d.child(field("선행", names(slice.deps))))
      .when(Boolean(why), (d) => d.child(field("상태", why)))
      .when(Boolean(reason), (d) => d.child(field("사유", reason, TROUBLE.has(n.status) ? t.blocked : t.muted)))
      .when(Boolean(task?.ask), (d) => d.child(field("질문", task.ask, t.accent)))
      .children((task?.result?.blockers ?? []).slice(0, 3).map((b) => field("막힘", b, t.blocked)))
      .child(h_flex().gap(5).flex_wrap()
        .when(Boolean(logTask), (d) => d.child(this.button(t, "node-log", n.role === "review" ? "계획 로그" : "로그 열기", (cx) => this.showTask(cx, m, logTask))))
        .when(sel !== now, (d) => d.child(this.button(t, "node-now", `현재 작업 · ${now.node.label}`, (cx) => { this.node = null; cx.notify(); }, t.accent))));
  }

  detail(t, m, archived = false) {
    const content = this.tab === TABS[1] ? this.graphTab(t, m) :
      this.tab === TABS[2] ? this.log(t, m) : this.checklist(t, m);
    return v_flex().id("mission-detail").flex_1().min_h(0).overflow_y_scrollbar().p(8).gap(9)
      .child(h_flex().gap(6).items_center()
        .child(this.button(t, "back", "‹ Missions", (cx) => this.select(cx, null)))
        .child(div().flex_1().text_color(t.dim).child(archived ? `HISTORY #${m.id}` : `MISSION #${m.id}`))
        .child(this.badge(t, m)))
      .child(div().id(`name-${m.id}`).text_size(/^@/.test(firstLine(m.title)) ? 14 : 16).font_semibold().cursor_pointer().hover((s) => s.text_color(t.accent))
        .on_click((_e, cx) => { cx.stop_propagation(); this.goOrigin(cx, m); }).child(heading(m)))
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
    return v_flex().id("root").size_full().min_w(0).overflow_hidden().bg(t.chrome).text_color(t.foreground).text_size(12)
      .child(h_flex().h(34).px(10).gap(7).items_center().border_b(1).border_color(t.border)
        .child(div().flex_1().font_semibold().child("Dbot"))
        .child(this.button(t, "place-toggle", "위치", (cx) => { this.placing = !this.placing; cx.notify(); }, this.placing ? t.accent : t.muted))
        .child(div().text_color(t.dim).child(this.data?.backend ?? ""))
        .child(div().size(7).rounded(4).bg(this.down ? t.blocked : this.data ? t.done : t.dim)))
      .when(this.placing, (d) => d.child(h_flex().px(10).py(5).gap(5).flex_wrap().border_b(1).border_color(t.border).text_size(11)
        .children(PLACES.map((p) => this.button(t, `place-${p.id}`, p.label, (cx) => this.place(cx, p.id), where(layout()) === p.id ? t.accent : t.muted)))))
      .child(this.settings(t))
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
