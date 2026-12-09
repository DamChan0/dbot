<script>
  import { PHASES, PHASE_LABEL } from './state.svelte.js';
  import { inView } from './inView.js';

  let { phase, round = 0, blockedAt = null } = $props();
  // A blocked mission shows where it stopped.
  const at = $derived(phase === 'blocked' ? (blockedAt ?? 'plan') : phase);
  const idx = $derived(PHASES.indexOf(at));
</script>

<ol class="stepper" class:blocked={phase === 'blocked'} use:inView>
  {#each PHASES as p, i (p)}
    <li class:done={i < idx || phase === 'done'} class:current={i === idx && phase !== 'done'} class:finished={phase === 'done'}>
      <span class="node">
        {#if i < idx || phase === 'done'}
          <svg viewBox="0 0 16 16"><path d="M3.5 8.5l3 3 6-7" /></svg>
        {:else}
          <span class="n">{i + 1}</span>
        {/if}
      </span>
      <span class="name">
        {PHASE_LABEL[p]}
        {#if (p === 'impl' || p === 'qa') && round > 0 && i === idx}<em>R{round}</em>{/if}
      </span>
      {#if i < PHASES.length - 1}
        <span class="bar"><span class="fill"></span></span>
      {/if}
    </li>
  {/each}
</ol>

<style>
  .stepper {
    display: flex;
    list-style: none;
    margin: 0;
    padding: 0;
    gap: 0;
    container-type: inline-size;
  }
  /* Narrow (session panel open): only the current step keeps its label. */
  @container (max-width: 620px) {
    li:not(.current):not(.finished) .name {
      display: none;
    }
  }
  /* Finished: nothing is current, so every label stays until it really cannot fit. */
  @container (max-width: 400px) {
    li:not(.current) .name {
      display: none;
    }
  }
  li {
    min-width: 0;
    display: flex;
    align-items: center;
    gap: var(--s2);
    flex: 1;
    color: var(--faint);
    font-size: 12px;
    font-weight: 550;
  }
  li:last-child {
    flex: none;
  }
  .node {
    position: relative;
    width: 22px;
    height: 22px;
    border-radius: 50%;
    display: grid;
    place-items: center;
    border: 1.5px solid var(--border-strong);
    background: var(--surface);
    flex: none;
    transition: opacity 300ms var(--ease);
  }
  .n {
    font-size: 10px;
  }
  li.done .node {
    border-color: transparent;
    background: rgba(62, 207, 142, 0.16);
  }
  li.done {
    color: var(--muted);
  }
  li.current {
    color: var(--text);
  }
  li.current .node {
    border-color: var(--accent);
    color: var(--accent);
  }
  li.current .node::after {
    content: '';
    position: absolute;
    inset: -5px;
    border-radius: 50%;
    border: 1.5px solid var(--accent);
    opacity: 0;
    animation: ping 2.4s steps(2) infinite;
  }
  .blocked li.current .node,
  .blocked li.current {
    color: var(--danger);
    border-color: var(--danger);
  }
  .blocked li.current .node::after {
    display: none;
  }
  @keyframes ping {
    from {
      transform: scale(0.8);
      opacity: 0.9;
    }
    33.3333%,
    to {
      transform: scale(1.5);
      opacity: 0;
    }
  }
  svg {
    width: 12px;
    height: 12px;
  }
  svg path {
    fill: none;
    stroke: var(--success);
    stroke-width: 2.4;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  .name {
    white-space: nowrap;
  }
  em {
    font-style: normal;
    margin-left: 4px;
    padding: 0 5px;
    border-radius: 6px;
    background: rgba(124, 156, 255, 0.16);
    color: var(--accent);
    font-size: 10px;
  }
  .bar {
    flex: 1;
    height: 2px;
    margin: 0 var(--s2);
    border-radius: 2px;
    background: var(--surface-3);
    overflow: hidden;
    min-width: 16px;
  }
  .fill {
    display: block;
    height: 100%;
    background: linear-gradient(90deg, var(--success), var(--accent));
    transform: scaleX(0);
    transform-origin: left;
    transition: transform 600ms var(--ease);
  }
  li.done .fill {
    transform: scaleX(1);
  }
</style>
