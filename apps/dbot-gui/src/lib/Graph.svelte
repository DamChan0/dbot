<script>
  import Node from './Node.svelte';
  import { columns, PHASE_LABEL } from './state.svelte.js';

  let { mission } = $props();

  const W = 184;
  const H = 76;
  const COL_GAP = 84;
  const ROW_GAP = 18;
  const PAD = 28;
  const HEAD = 34;

  const layout = $derived.by(() => {
    const cols = columns(mission);
    const tallest = Math.max(1, ...cols.map((c) => c.tasks.length));
    const height = tallest * H + (tallest - 1) * ROW_GAP;
    const pos = new Map();
    cols.forEach((c, i) => {
      const h = c.tasks.length * H + (c.tasks.length - 1) * ROW_GAP;
      const top = PAD + HEAD + (height - h) / 2;
      c.x = PAD + i * (W + COL_GAP);
      c.tasks.forEach((t, j) => pos.set(t.id, { x: c.x, y: top + j * (H + ROW_GAP) }));
    });
    const edges = [];
    for (let i = 1; i < cols.length; i++) {
      for (const a of cols[i - 1].tasks) {
        for (const b of cols[i].tasks) {
          const p = pos.get(a.id);
          const q = pos.get(b.id);
          const x1 = p.x + W;
          const y1 = p.y + H / 2;
          const x2 = q.x;
          const y2 = q.y + H / 2;
          const k = COL_GAP / 2;
          edges.push({
            id: `${a.id}-${b.id}`,
            d: `M${x1} ${y1} C${x1 + k} ${y1} ${x2 - k} ${y2} ${x2} ${y2}`,
            state: b.status,
          });
        }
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

  // Follow the work: when a new column appears, bring it into view.
  let canvas = $state();
  $effect(() => {
    void layout.cols.length;
    const box = canvas?.parentElement;
    if (!box) return;
    const reduce = matchMedia('(prefers-reduced-motion: reduce)').matches;
    box.scrollTo({ left: box.scrollWidth, behavior: reduce ? 'auto' : 'smooth' });
  });
</script>

<div class="canvas" bind:this={canvas} style="width:{layout.width}px; height:{layout.height}px">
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
    </div>
  {/each}
  {#each mission.tasks as t (t.id)}
    {@const p = layout.pos.get(t.id)}
    <Node task={t} slice={t.slice != null ? mission.slices[t.slice] : null} x={p.x} y={p.y} />
  {/each}
</div>

<style>
  .canvas {
    position: relative;
    min-width: 100%;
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
