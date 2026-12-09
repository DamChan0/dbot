// Client mirror of dbotd state: one snapshot on connect, then events applied in place
// (fine-grained updates, so only the nodes that changed re-render).

import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { MediaQuery } from 'svelte/reactivity';

/** Window too narrow for a side-by-side session panel: it becomes an overlay drawer. */
export const narrow = new MediaQuery('max-width: 1439px');
export const reducedMotion = new MediaQuery('prefers-reduced-motion: reduce');

/** Short per-mission task number (ids pack `mission << 16 | n`). */
export const shortId = (id) => id & 0xffff;

/** "Impl · a" / "Verify" / "Planner": how a task is named for people. */
export function taskLabel(m, t) {
  const slice = t.slice != null ? m?.slices?.[t.slice]?.name : null;
  return slice ? `${ROLE_LABEL[t.role]} · ${slice}` : ROLE_LABEL[t.role];
}

/** A planner whose plan was rejected: a later planner replaced it. */
export const superseded = (m, t) => t.role === 'planner' && m.tasks.findLast((x) => x.role === 'planner') !== t;

export const PHASES = ['plan', 'plan_review', 'recon', 'impl', 'qa', 'done'];
export const PHASE_LABEL = {
  plan: 'Plan',
  plan_review: 'Review',
  recon: 'Recon',
  impl: 'Impl',
  qa: 'QA',
  done: 'Done',
  blocked: 'Blocked',
};
export const ROLE_LABEL = {
  planner: 'Planner',
  recon: 'Recon',
  impl: 'Impl',
  qa_verify: 'Verify',
  qa_review: 'Review',
  qa_ui: 'UI check',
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
const FINISHED = new Set(['done', 'failed', 'blocked', 'retried']);
export const isFinished = (status) => FINISHED.has(status);

/** How long after its last output a session still shows the typing indicator. */
const TYPING_MS = 2500;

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

  async act(req, okText) {
    try {
      const r = await invoke('request', { req });
      if (okText) this.toast(okText, 'success');
      return r;
    } catch (e) {
      const msg = String(e);
      // The socket is gone: say what to do instead of showing the OS error.
      this.toast(/^dbotd: /.test(msg) ? "Can't reach dbotd. Start it with `dbot daemon`, then retry." : msg, 'error');
      return null;
    }
  }

  #snapshot(s) {
    this.backend = s.backend;
    this.missions = s.missions;
    if (this.selected == null || !this.mission(this.selected)) {
      const live = s.missions.findLast((m) => !['done', 'blocked'].includes(m.phase));
      this.select((live ?? s.missions.at(-1))?.id ?? null);
    }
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
        phase: 'plan',
        round: 0,
        cancelled: false,
        slices: [],
        ui_change: false,
        tasks: [],
      });
      if (this.selected == null || this.mission(this.selected)?.phase === 'done') {
        this.select(ev.id);
      }
      this.toast(`Mission ${ev.id} created`);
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
        if (ev.phase === 'plan_review') this.toast(`Mission ${mid}: plan ready for review`, 'warning');
        if (ev.phase === 'done') {
          this.celebrate = mid;
          this.toast(`Mission ${mid} done`, 'success');
        }
        if (ev.phase === 'blocked') this.toast(`Mission ${mid} blocked`, 'error');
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
        this.toast(`${taskLabel(m, t)} asks a question`, 'warning');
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
  }

  async start() {
    await listen('dbot:connected', () => (this.connected = true));
    await listen('dbot:disconnected', () => (this.connected = false));
    await listen('dbot:line', (e) => this.apply(e.payload));
    await invoke('start');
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
  const phase = m.phase === 'blocked' ? lastPhase(m) : m.phase;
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
