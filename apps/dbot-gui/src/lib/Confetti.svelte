<script>
  import { store } from './state.svelte.js';

  const COLORS = ['#7c9cff', '#3ecf8e', '#f5b74f', '#f06a6a', '#5cc8ff', '#c792ea'];
  let pieces = $state([]);
  let timer;

  $effect(() => {
    if (store.celebrate == null) return;
    store.celebrate = null;
    if (matchMedia('(prefers-reduced-motion: reduce)').matches || document.hidden) return;
    pieces = Array.from({ length: 90 }, (_, i) => ({
      i,
      x: 50 + (Math.random() - 0.5) * 30,
      dx: (Math.random() - 0.5) * 900,
      dy: 380 + Math.random() * 420,
      up: 120 + Math.random() * 260,
      r: (Math.random() - 0.5) * 1440,
      d: 1400 + Math.random() * 900,
      c: COLORS[i % COLORS.length],
      w: 6 + Math.random() * 6,
    }));
    clearTimeout(timer);
    timer = setTimeout(() => (pieces = []), 2600);
  });
</script>

{#if pieces.length}
  <div class="confetti" aria-hidden="true">
    {#each pieces as p (p.i)}
      <i
        style="left:{p.x}%; --dx:{p.dx}px; --dy:{p.dy}px; --up:{-p.up}px; --r:{p.r}deg; --d:{p.d}ms; background:{p.c}; width:{p.w}px; height:{p.w * 0.45}px"
      ></i>
    {/each}
  </div>
{/if}

<style>
  .confetti {
    position: fixed;
    inset: 0;
    pointer-events: none;
    overflow: hidden;
    z-index: 30;
  }
  i {
    position: absolute;
    top: 30%;
    border-radius: 2px;
    animation: burst var(--d) cubic-bezier(0.2, 0.7, 0.4, 1) forwards;
  }
  @keyframes burst {
    0% {
      transform: translate(0, 0) rotate(0);
      opacity: 1;
    }
    30% {
      transform: translate(calc(var(--dx) * 0.4), var(--up)) rotate(calc(var(--r) * 0.3));
      opacity: 1;
    }
    100% {
      transform: translate(var(--dx), var(--dy)) rotate(var(--r));
      opacity: 0;
    }
  }
</style>
