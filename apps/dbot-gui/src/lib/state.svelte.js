// Client mirror of dbotd state: one snapshot on connect, then events applied in place
// (fine-grained updates, so only the nodes that changed re-render).

import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { MediaQuery } from 'svelte/reactivity';

/** The session panel is always an overlay drawer: chat and graph already share the row. */
export const narrow = { current: true };
export const reducedMotion = new MediaQuery('prefers-reduced-motion: reduce');

/** Short per-mission task number (ids pack `mission << 16 | n`). */
export const shortId = (id) => id & 0xffff;

/** "구현 a" / "테스트" / "계획": how a task is named for people. */
export function taskLabel(m, t) {
  const slice = t.slice != null ? m?.slices?.[t.slice]?.name : null;
  return slice ? `${ROLE_LABEL[t.role]} ${slice}` : ROLE_LABEL[t.role];
}

/** A planner whose plan was rejected: a later planner replaced it. */
export const superseded = (m, t) => t.role === 'planner' && m.tasks.findLast((x) => x.role === 'planner') !== t;

export const PHASES = ['plan', 'plan_review', 'recon', 'impl', 'qa', 'done'];
export const PHASE_LABEL = {
  plan: '계획',
  plan_review: '승인',
  recon: '조사',
  impl: '구현',
  qa: '검증',
  done: '완료',
  failed: '실패',
  blocked: '막힘',
};
export const ROLE_LABEL = {
  planner: '계획',
  recon: '조사',
  impl: '구현',
  qa_verify: '테스트',
  qa_review: '리뷰',
  qa_ui: 'UI 확인',
};
export const STATUS_LABEL = {
  queued: '대기',
  running: '실행 중',
  done: '완료',
  failed: '실패',
  blocked: '막힘',
  stalled: '멈춤',
  retried: '재시도됨',
};
const ROLE_PHASE = {
  planner: 'plan',
  recon: 'recon',
  impl: 'impl',
  qa_verify: 'qa',
  qa_review: 'qa',
  qa_ui: 'qa',
};
export const roleTaskPhase = (role) => ROLE_PHASE[role];
export const problem = (phase) => phase === 'blocked' || phase === 'failed';
export const settled = (phase) => phase === 'done' || problem(phase);
const FINISHED = new Set(['done', 'failed', 'blocked', 'retried']);
export const isFinished = (status) => FINISHED.has(status);

/** How long after its last output a session still shows the typing indicator. */
const TYPING_MS = 2500;
const CHAT_CAP = 200;

class Store {
  connected = $state(false);
  backend = $state('pty');
  missions = $state([]);
  selected = $state(null); // mission id
  session = $state(null); // task id shown in the session panel
  /** session id → last activity time; only sessions active recently are present. */
  typing = $state({});
  toasts = $state([]);
  /** Wall-clock ms of the last line from dbotd (shown while offline). Not reactive. */
  lastSync = 0;
  /** Mission id that just reached Done (drives the confetti). */
  celebrate = $state(null);
  workspaces = $state([]);
  ws = $state(null); // focused workspace id
  /** workspace id → last CHAT_CAP chat lines (history is read on demand, never kept whole). */
  chats = $state({});
  usage = $state(null);
  usageBusy = false;
  /** Models omp offers ({selector, name, provider}); empty until loaded or when the lookup fails. */
  models = $state([]);
  modelsBusy = false;
  engine = $state({ state: 'idle' });
  /** Fake-worker mode for an engine this app starts (kept across runs). */
  fake = $state(localStorage.getItem('dbot.fake') === '1');
  #toastId = 0;
  #typingTimers = new Map();

  mission(id) {
    return this.missions.find((m) => m.id === id);
  }

  get current() {
    return this.selected == null ? null : this.mission(this.selected);
  }

  task(id) {
    const m = this.mission(id >>> 16);
    return m?.tasks.find((t) => t.id === id);
  }

  /** Selects a mission; the session panel belongs to the previous one, so it closes. */
  select(id) {
    if (this.selected === id) return;
    this.selected = id;
    this.session = null;
  }

  toast(text, kind = 'info') {
    const id = ++this.#toastId;
    this.toasts.push({ id, text, kind });
    setTimeout(() => {
      this.toasts = this.toasts.filter((t) => t.id !== id);
    }, 3800);
  }

  /** `quiet`: no toast on failure (background loads). */
  async act(req, okText, quiet = false) {
    try {
      const r = await invoke('request', { req });
      if (okText) this.toast(okText, 'success');
      return r;
    } catch (e) {
      const msg = String(e);
      if (quiet) return null;
      // The socket is gone: say what to do instead of showing the OS error.
      this.toast(/^dbotd: /.test(msg) ? '엔진에 연결할 수 없습니다. 왼쪽 아래 상태에서 다시 시작해 주세요.' : msg, 'error');
      return null;
    }
  }

  workspace(id) {
    return this.workspaces.find((w) => w.id === id);
  }

  get standaloneRuns() {
    return this.missions.filter((m) => m.workspace == null && m.kind === 'solo');
  }

  /** Missions of the focused workspace, newest last. */
  get wsMissions() {
    if (this.ws == null) return this.standaloneRuns;
    return this.missions.filter((m) => m.workspace === this.ws);
  }

  /** Focuses a workspace: its chat, and its newest open mission in the flow pane. */
  selectWs(id) {
    this.ws = id;
    this.session = null;
    // Without a workspace, show CLI runs in the standalone list.
    const ms = this.wsMissions;
    const open = ms.findLast((m) => !settled(m.phase));
    this.select((open ?? ms.at(-1))?.id ?? null);
    if (id != null && !this.chats[id]) this.loadChat(id);
  }

  #snapshot(s) {
    this.backend = s.backend;
    this.missions = s.missions;
    this.workspaces = s.workspaces ?? [];
    if ((this.ws != null && !this.workspace(this.ws)) || (this.ws == null && this.selected == null)) this.selectWs(this.workspaces[0]?.id ?? null);
    else if (this.selected == null || !this.mission(this.selected)) this.selectWs(this.ws);
    // History is read on demand: reload what we show after a reconnect, drop the rest.
    for (const id of Object.keys(this.chats)) if (!this.workspaces.some((w) => String(w.id) === id)) delete this.chats[id];
    if (this.ws != null) this.loadChat(this.ws);
  }

  #activity(session) {
    this.typing[session] = true;
    clearTimeout(this.#typingTimers.get(session));
    this.#typingTimers.set(
      session,
      setTimeout(() => {
        delete this.typing[session];
        this.#typingTimers.delete(session);
      }, TYPING_MS),
    );
  }

  #event(mid, ev, env) {
    if (ev.t === 'MissionCreated') {
      this.missions.push({
        id: ev.id,
        title: ev.title,
        cwd: ev.cwd,
        phase: ev.kind === 'solo' ? 'impl' : 'plan',
        kind: ev.kind ?? 'full',
        round: 0,
        cancelled: false,
        slices: [],
        ui_change: false,
        workspace: ev.workspace ?? null,
        tasks: [],
      });
      if ((ev.workspace ?? null) === this.ws && (ev.workspace != null || ev.kind === 'solo')
          && (this.selected == null || settled(this.mission(this.selected)?.phase))) {
        this.select(ev.id);
      }
      this.toast(`미션 ${ev.id}을 시작했어요`);
      return;
    }
    const m = this.mission(mid);
    if (!m) return;
    const t = ev.task != null ? m.tasks.find((x) => x.id === ev.task) : null;
    switch (ev.t) {
      case 'PhaseEntered':
        m.phase = ev.phase;
        m.round = ev.round;
        if (env.slices) m.slices = env.slices;
        if (env.ui_change != null) m.ui_change = env.ui_change;
        if (ev.phase === 'plan_review') this.toast(`미션 ${mid}: 계획 승인을 기다려요`, 'warning');
        if (ev.phase === 'done') {
          this.celebrate = mid;
          this.toast(`미션 ${mid}을 마쳤어요`, 'success');
        }
        if (problem(ev.phase)) this.toast(`미션 ${mid}: ${PHASE_LABEL[ev.phase]}`, 'error');
        break;
      case 'TaskQueued':
        m.tasks.push({
          id: ev.task,
          role: ev.role,
          slice: ev.slice,
          round: m.round,
          status: 'queued',
          session: null,
          backend: null,
        });
        break;
      case 'TaskStarted':
        if (!t) break;
        t.status = 'running';
        t.session = ev.session;
        t.backend = ev.backend;
        break;
      case 'TaskFinished':
        if (!t) break;
        t.status = ev.result.status;
        t.result = ev.result;
        delete t.ask;
        break;
      case 'TaskStalled':
        if (t && !isFinished(t.status)) t.status = 'stalled';
        break;
      case 'TaskRetried':
        if (t) t.status = 'retried';
        break;
      case 'AskRaised':
        if (!t) break;
        t.ask = ev.question;
        this.toast(`${taskLabel(m, t)}가 질문을 보냈어요`, 'warning');
        break;
      case 'Answered':
        if (t) delete t.ask;
        break;
      case 'Cancelled':
        m.cancelled = true;
        m.phase = 'blocked';
        for (const x of m.tasks) {
          if (!isFinished(x.status)) {
            x.status = 'blocked';
            x.result = { status: 'blocked', summary: 'cancelled' };
            delete x.ask;
          }
        }
        break;
    }
  }

  apply(line) {
    this.lastSync = Date.now();
    const v = JSON.parse(line);
    if (v.missions) this.#snapshot(v);
    else if (v.activity != null) this.#activity(v.activity);
    else if (v.event) this.#event(v.mission, v.event, v);
    else if (v.t) this.#wsEvent(v);
  }

  /** Workspace, chat and lead events (top-level lines, no mission envelope). */
  #wsEvent(v) {
    switch (v.t) {
      case 'WorkspaceChanged': {
        const i = this.workspaces.findIndex((w) => w.id === v.workspace.id);
        if (i >= 0) this.workspaces[i] = v.workspace;
        else this.workspaces.push(v.workspace);
        if (this.ws == null) this.selectWs(v.workspace.id);
        break;
      }
      case 'WorkspaceDeleted':
        this.workspaces = this.workspaces.filter((w) => w.id !== v.id);
        delete this.chats[v.id];
        if (this.ws === v.id) this.selectWs(this.workspaces[0]?.id ?? null);
        break;
      case 'Chat':
        this.#pushChat(v.workspace, v.msg);
        break;
      case 'LeadBusy': {
        const w = this.workspace(v.workspace);
        if (w) {
          w.busy = v.busy;
          w.queued = v.queued;
        }
        break;
      }
    }
  }

  #pushChat(id, msg) {
    const list = (this.chats[id] ??= []);
    if (msg.role === 'user' && !msg.files?.length) {
      // The engine echoes our own message: replace the optimistic copy instead of doubling it.
      const i = list.findIndex((x) => x.pending && x.text === msg.text);
      if (i >= 0) list.splice(i, 1);
    }
    list.push(msg);
    if (list.length > CHAT_CAP) list.splice(0, list.length - CHAT_CAP);
  }

  async loadChat(id) {
    const r = await this.act({ op: 'chat_history', workspace: id, limit: CHAT_CAP }, null, true);
    if (r && this.workspace(id)) this.chats[id] = r.messages.slice(-CHAT_CAP);
  }

  async send(text, files) {
    const id = this.ws;
    const t = text.trim();
    if (id == null || (!t && !files.length)) return false;
    // Attachment paths change when stored. Render those messages from the engine's echo.
    if (files.length) return !!(await this.act({ op: 'chat', workspace: id, text: t, files }));
    // Show it before the reply: the engine's Chat echo can overtake the reply and swaps this copy out.
    const ts = Date.now();
    (this.chats[id] ??= []).push({ ts, role: 'user', text: t, pending: true });
    const r = await this.act({ op: 'chat', workspace: id, text: t });
    if (!r) this.chats[id] = this.chats[id].filter((x) => !(x.pending && x.ts === ts));
    return !!r;
  }

  async loadUsage(refresh = false) {
    if (!this.connected || this.usageBusy) return;
    this.usageBusy = true;
    const r = await this.act({ op: 'usage', refresh }, null, true);
    this.usageBusy = false;
    this.usage = r ? { items: r.items ?? [], at: r.fetched_at ?? Date.now() } : { error: true, items: [], at: Date.now() };
  }

  /** Loads the model list once; a failed lookup leaves it empty and is retried on the next call. */
  async loadModels() {
    if (!this.connected || this.modelsBusy || this.models.length) return;
    this.modelsBusy = true;
    const r = await this.act({ op: 'models' }, null, true);
    this.modelsBusy = false;
    if (r?.models) this.models = r.models;
  }

  async startEngine(fake) {
    this.engine = { state: 'starting' };
    try {
      await invoke('engine_ensure', { fake });
      this.engine = { state: 'ok' };
    } catch (e) {
      this.engine = { state: 'failed', error: String(e) };
    }
  }

  async restartEngine(fake) {
    this.engine = { state: 'starting' };
    try {
      await invoke('engine_restart', { fake });
      this.engine = { state: 'ok' };
    } catch (e) {
      this.engine = { state: 'failed', error: String(e) };
    }
  }

  async start() {
    await listen('dbot:connected', () => {
      this.connected = true;
      this.loadUsage();
      this.loadModels();
    });
    await listen('dbot:disconnected', () => (this.connected = false));
    await listen('dbot:line', (e) => this.apply(e.payload));
    await invoke('start');
    // Usage is refreshed every 120 s, and only while someone can see the window.
    setInterval(() => {
      if (document.visibilityState === 'visible' && !document.documentElement.classList.contains('paused')) this.loadUsage();
    }, 120_000);
    await this.startEngine(this.fake);
  }
}

export const store = new Store();

/** Tasks needing the user: plan review + open questions. */
export function alerts(m) {
  return (m.phase === 'plan_review' ? 1 : 0) + m.tasks.filter((t) => t.ask).length;
}

export function isLive(m) {
  return m.tasks.some((t) => t.status === 'running');
}

/** 0..1 completion estimate: phase position plus progress inside the current phase. */
export function progress(m) {
  if (m.phase === 'done') return 1;
  const weights = { plan: 0, plan_review: 0.12, recon: 0.2, impl: 0.3, qa: 0.72 };
  const span = { plan: 0.12, plan_review: 0.08, recon: 0.1, impl: 0.42, qa: 0.28 };
  if (m.kind === 'solo') return m.phase === 'qa' ? 0.75 : 0;
  const phase = problem(m.phase) ? lastPhase(m) : m.phase;
  const inPhase = m.tasks.filter((t) => roleTaskPhase(t.role) === phase && t.round === m.round);
  const done = inPhase.filter((t) => isFinished(t.status)).length;
  const frac = inPhase.length ? done / inPhase.length : 0;
  return Math.min(1, (weights[phase] ?? 0) + (span[phase] ?? 0) * frac);
}

function lastPhase(m) {
  const t = m.tasks.at(-1);
  return t ? roleTaskPhase(t.role) : 'plan';
}

/** Graph columns: one per (phase, round) in order of appearance. */
export function columns(m) {
  const cols = [];
  let planners = 0;
  for (const t of m.tasks) {
    if (m.kind === 'solo' && t.status === 'retried') continue;
    const phase = roleTaskPhase(t.role);
    // A rejected plan stays in the graph; its re-plan gets a column of its own.
    const key = phase === 'plan' ? `plan:${planners++}` : `${phase}:${phase === 'recon' ? 0 : t.round}`;
    let c = cols.find((x) => x.key === key);
    if (!c) {
      c = { key, phase, round: t.round, tasks: [] };
      cols.push(c);
    }
    c.tasks.push(t);
  }
  return cols;
}

/** Strips ANSI/OSC escapes and keeps the last `max` non-empty lines of terminal output. */
export function plainTail(text, max = 400) {
  const clean = text
    .replace(/\x1b\][^\x07\x1b]*(\x07|\x1b\\)/g, '')
    .replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, '')
    .replace(/\x1b[@-_]/g, '')
    .replace(/\r(?!\n)/g, '\n')
    .replace(/[\x00-\x08\x0b-\x1f\x7f]/g, '');
  const lines = clean.split('\n').filter((l) => l.trim() !== '');
  return lines.slice(-max).join('\n');
}

export function decodeB64(b64) {
  const bin = atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return new TextDecoder().decode(bytes);
}
