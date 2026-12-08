<script>
  // Circular progress drawn by rotating two clipped half-rings (transform-only motion).
  let { value = 0, size = 34, stroke = 3.5, done = false, blocked = false } = $props();
  const right = $derived(Math.min(value, 0.5) * 360);
  const left = $derived(Math.max(0, value - 0.5) * 360);
</script>

<div
  class="ring"
  class:done
  class:blocked
  style="--size:{size}px; --stroke:{stroke}px"
  role="progressbar"
  aria-valuemin="0"
  aria-valuemax="100"
  aria-valuenow={Math.round(value * 100)}
>
  <div class="track"></div>
  <div class="side right"><div class="half from-left" style="transform: rotate({right}deg)"></div></div>
  <div class="side left"><div class="half from-right" style="transform: rotate({left}deg)"></div></div>
  <span class="pct">
    {#if done}
      <svg viewBox="0 0 16 16" width="13" height="13"><path d="M3.5 8.5l3 3 6-7" /></svg>
    {:else}
      {Math.round(value * 100)}
    {/if}
  </span>
</div>

<style>
  .ring {
    position: relative;
    width: var(--size);
    height: var(--size);
    flex: none;
    --c: var(--accent);
  }
  .ring.done {
    --c: var(--success);
  }
  .ring.blocked {
    --c: var(--danger);
  }
  .track,
  .half {
    position: absolute;
    inset: 0;
    border-radius: 50%;
    border: var(--stroke) solid var(--surface-3);
  }
  .half {
    border-color: var(--c);
    transition: transform 700ms var(--ease);
  }
  .side {
    position: absolute;
    inset: 0;
  }
  .side.right {
    clip-path: inset(0 0 0 50%);
  }
  .side.left {
    clip-path: inset(0 50% 0 0);
  }
  .half.from-left {
    clip-path: inset(0 50% 0 0);
  }
  .half.from-right {
    clip-path: inset(0 0 0 50%);
  }
  .pct {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    font-size: 10px;
    font-weight: 600;
    color: var(--muted);
    font-variant-numeric: tabular-nums;
  }
  svg path {
    fill: none;
    stroke: var(--success);
    stroke-width: 2.2;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
</style>
