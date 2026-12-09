<script module>
  // Scroll offset per mission: switching missions comes back to where you were.
  const saved = new Map();
</script>

<script>
  import { untrack } from 'svelte';
  import Node from './Node.svelte';
  import { store, columns, superseded, narrow, reducedMotion, PHASE_LABEL } from './state.svelte.js';

  let { mission } = $props();

  const W = 184;
  const H = 76;
  const COL_GAP = 84;
  const ROW_GAP = 18;
  const PAD = 28;
  const HEAD = 34;
  /** The graph is fitted into its box within this range; below MIN it scrolls instead. */
  const MIN_SCALE = 0.6;
  const MAX_SCALE = 1.2;
  /** Width the overlay session panel covers on the right (keep in sync with SessionPanel). */
  const DRAWER = 440;
  const MARGIN = 24;

  const layout = $derived.by(() => {
    const cols = columns(mission);
    const tallest = Math.max(1, ...cols.map((c) => c.tasks.length));
    const height = tallest * H + (tallest - 1) * ROW_GAP;
    const pos = new Map();
    cols.forEach((c, i) => {
      const h = c.tasks.length * H + (c.tasks.length - 1) * ROW_GAP;
      const top = PAD + HEAD + (height - h) / 2;
      c.x = PAD + i * (W + COL_GAP);
      c.top = top;
      c.h = h;
      c.tasks.forEach((t, j) => pos.set(t.id, { x: c.x, y: top + j * (H + ROW_GAP) }));
    });
    const edges = [];
    for (let i = 1; i < cols.length; i++) {
      const A = cols[i - 1].tasks;
      const B = cols[i].tasks;
      const x1 = cols[i - 1].x + W;
      const x2 = cols[i].x;
      const mid = (t) => pos.get(t.id).y + H / 2;
      if (A.length === 1 || B.length === 1) {
        // Fan-out / fan-in: one curve per task.
        const k = COL_GAP / 2;
        for (const a of A) {
          for (const b of B) {
            edges.push({
              id: `${a.id}-${b.id}`,
              d: `M${x1} ${mid(a)} C${x1 + k} ${mid(a)} ${x2 - k} ${mid(b)} ${x2} ${mid(b)}`,
              state: b.status,
            });
          }
        }
      } else {
        // N×M would be a tangle: every task joins one shared bus between the columns.
        const bx = x1 + COL_GAP / 2;
        const ys = [...A, ...B].map(mid);
        for (const a of A) edges.push({ id: `${a.id}>${i}`, d: `M${x1} ${mid(a)} H${bx}`, state: a.status });
        for (const b of B) edges.push({ id: `${i}>${b.id}`, d: `M${bx} ${mid(b)} H${x2}`, state: b.status });
        const live = B.some((b) => b.status === 'running');
        edges.push({
          id: `bus${i}`,
          d: `M${bx} ${Math.min(...ys)} V${Math.max(...ys)}`,
          state: live ? 'running' : B.every((b) => b.status === 'done') ? 'done' : '',
        });
      }
    }
    // Slice dependencies inside an Impl column: arcs on the right side.
    const deps = [];
    for (const c of cols.filter((c) => c.phase === 'impl')) {
      for (const t of c.tasks) {
        const s = mission.slices[t.slice];
        for (const d of s?.deps ?? []) {
          const from = c.tasks.find((x) => x.slice === d);
          if (!from) continue;
          const p = pos.get(from.id);
          const q = pos.get(t.id);
          const x = p.x + W;
          const bend = 26 + Math.abs(q.y - p.y) * 0.12;
          deps.push({
            id: `${from.id}>${t.id}`,
            d: `M${x - 10} ${p.y + H - 6} C${x + bend} ${p.y + H}, ${x + bend} ${q.y}, ${x - 10} ${q.y + 6}`,
          });
        }
      }
    }
    return {
      cols,
      pos,
      edges,
      deps,
      width: PAD * 2 + cols.length * W + Math.max(0, cols.length - 1) * COL_GAP,
      height: PAD * 2 + HEAD + height,
    };
  });

  // Fit to the box (initial, window resize, session panel opening); floor + 1px slack
  // keep a fitted graph from ever showing a scrollbar, which would change the box again.
  let box = $state();
  let cw = $state(0);
  let ch = $state(0);
  // The overlay session panel covers the right edge: the graph fits (and may scroll) left of it.
  const gutter = $derived(narrow.current && store.session != null ? DRAWER : 0);
  const scale = $derived(
    cw && ch
      ? Math.floor(
          Math.min(
            MAX_SCALE,
            Math.max(MIN_SCALE, Math.min((cw - gutter - 1) / layout.width, (ch - 1) / layout.height)),
          ) * 1000,
        ) / 1000
      : 1,
  );

  /** Scrolls the least that brings `r` (scaled canvas px) into the part of the box still visible. */
  function reveal(r, smooth) {
    if (!box) return;
    const viewW = Math.max(r.w, box.clientWidth - gutter);
    const viewH = box.clientHeight;
    let left = box.scrollLeft;
    let top = box.scrollTop;
    if (r.x - MARGIN < left) left = r.x - MARGIN;
    else if (r.x + r.w + MARGIN > left + viewW) left = r.x + r.w + MARGIN - viewW;
    if (r.y - MARGIN < top) top = r.y - MARGIN;
    else if (r.y + r.h + MARGIN > top + viewH) top = r.y + r.h + MARGIN - viewH;
    box.scrollTo({ left, top, behavior: smooth && !reducedMotion.current ? 'smooth' : 'auto' });
  }

  const nodeRect = (t) => {
    const p = layout.pos.get(t.id);
    return p && { x: p.x * scale, y: p.y * scale, w: W * scale, h: H * scale };
  };
  const colRect = (c) => ({ x: c.x * scale, y: c.top * scale, w: W * scale, h: c.h * scale });

  // First layout: back where the user left this mission, else at the newest column.
  let placed = false;
  $effect(() => {
    if (!box || !cw || placed) return;
    placed = true;
    untrack(() => {
      const s = saved.get(mission.id);
      if (s) box.scrollTo({ left: s.left, top: s.top, behavior: 'auto' });
      else reveal(colRect(layout.cols.at(-1)), false);
    });
  });

  // Follow the work: a new column comes into view.
  let seen = untrack(() => layout.cols.length);
  $effect(() => {
    const n = layout.cols.length;
    if (n <= seen) return void (seen = n);
    seen = n;
    untrack(() => reveal(colRect(layout.cols[n - 1]), true));
  });

  // The clicked node stays visible, also after the panel opens or the window resizes.
  $effect(() => {
    void scale;
    void cw;
    void ch;
    void narrow.current;
    const id = store.session;
    if (id == null) return;
    untrack(() => {
      const t = mission.tasks.find((x) => x.id === id);
      const r = t && nodeRect(t);
      if (r) reveal(r, true);
    });
  });
</script>

<div
  class="scroller"
  bind:this={box}
  bind:clientWidth={cw}
  bind:clientHeight={ch}
  onscroll={() => saved.set(mission.id, { left: box.scrollLeft, top: box.scrollTop })}
>
  <div class="sizer" style="width:{Math.floor(layout.width * scale) + gutter}px; height:{Math.floor(layout.height * scale)}px">
    <div class="canvas" style="width:{layout.width}px; height:{layout.height}px; transform: scale({scale})">
      <svg class="edges" width={layout.width} height={layout.height} aria-hidden="true">
        <defs>
          <marker id="arrow" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
            <path d="M0 1L9 5L0 9z" fill="var(--warning)" />
          </marker>
        </defs>
        {#each layout.edges as e (e.id)}
          <path class="edge {e.state}" d={e.d} />
        {/each}
        {#each layout.deps as e (e.id)}
          <path class="dep" d={e.d} marker-end="url(#arrow)" />
        {/each}
      </svg>
      {#each layout.cols as c (c.key)}
        <div class="col-head" style="transform: translate({c.x}px, {PAD}px)">
          {PHASE_LABEL[c.phase]}
          {#if c.phase === 'impl' || c.phase === 'qa'}<span>round {c.round}</span>{/if}
          {#if c.phase === 'plan' && c.tasks[0] && superseded(mission, c.tasks[0])}<span>rejected</span>{/if}
        </div>
      {/each}
      {#each mission.tasks as t (t.id)}
        {@const p = layout.pos.get(t.id)}
        <Node
          task={t}
          slice={t.slice != null ? mission.slices[t.slice] : null}
          replaced={superseded(mission, t)}
          x={p.x}
          y={p.y}
        />
      {/each}
    </div>
  </div>
</div>

<style>
  .scroller {
    position: absolute;
    inset: 0;
    overflow: auto;
  }
  .sizer {
    position: relative;
  }
  .canvas {
    position: absolute;
    left: 0;
    top: 0;
    transform-origin: 0 0;
  }
  .edges {
    position: absolute;
    inset: 0;
    overflow: visible;
  }
  .edge {
    fill: none;
    stroke: var(--border-strong);
    stroke-width: 1.5;
    transition: opacity 400ms var(--ease);
  }
  .edge.running {
    stroke: var(--accent);
    opacity: 0.75;
  }
  .edge.done {
    stroke: rgba(62, 207, 142, 0.45);
  }
  .edge.failed,
  .edge.blocked {
    stroke: rgba(240, 106, 106, 0.45);
  }
  .edge.queued {
    stroke-dasharray: 4 5;
  }
  .dep {
    fill: none;
    stroke: var(--warning);
    stroke-width: 1.4;
    stroke-dasharray: 3 4;
    opacity: 0.8;
  }
  .col-head {
    position: absolute;
    left: 0;
    top: 0;
    width: 184px;
    display: flex;
    gap: var(--s2);
    align-items: baseline;
    font-size: 11px;
    font-weight: 650;
    letter-spacing: 0.08em;
    text-transform: uppercase;
    color: var(--muted);
    transition: transform 500ms var(--ease);
  }
  .col-head span {
    font-weight: 500;
    letter-spacing: 0.02em;
    text-transform: none;
    color: var(--faint);
  }
</style>
