<script>
  import { store, ROLE_LABEL } from './state.svelte.js';
  import { inView } from './inView.js';

  let { task, slice = null, replaced = false, x, y } = $props();
  const typing = $derived(task.session != null && store.typing[task.session]);
  const selected = $derived(store.session === task.id);
  const STATUS = {
    queued: 'Queued',
    running: 'Running',
    done: 'Done',
    failed: 'Failed',
    blocked: 'Blocked',
    stalled: 'Stalled',
    retried: 'Retried',
  };
  const JOB = {
    planner: 'Draft the plan',
    recon: 'Map the codebase',
    qa_verify: 'Run the checks',
    qa_review: 'Review the diff',
    qa_ui: 'Check the UI',
  };
</script>

<button
  class="node {task.status}"
  class:selected
  class:replaced
  class:asking={!!task.ask}
  style="transform: translate({x}px, {y}px)"
  onclick={() => (store.session = task.id)}
  aria-label="{ROLE_LABEL[task.role]}{slice ? ` · ${slice.name}` : ''}, {replaced ? 'rejected' : task.status}"
  use:inView
>
  <span class="inner">
    <span class="top">
      <span class="role">{ROLE_LABEL[task.role]}</span>
      <span class="icon" aria-hidden="true">
        {#if task.status === 'done'}
          <svg viewBox="0 0 20 20" class="check">
            <circle cx="10" cy="10" r="9" />
            <g class="wipe"><path d="M5.8 10.4l2.8 2.8 5.6-6.2" /></g>
          </svg>
        {:else if task.status === 'failed' || task.status === 'blocked'}
          <svg viewBox="0 0 20 20" class="x"><circle cx="10" cy="10" r="9" /><path d="M7 7l6 6M13 7l-6 6" /></svg>
        {:else if task.status === 'stalled'}
          <svg viewBox="0 0 20 20" class="clock"><circle cx="10" cy="10" r="8" /><path d="M10 5.5V10l3 2" /></svg>
        {:else if task.status === 'running'}
          <span class="spinner"></span>
        {:else}
          <span class="hollow"></span>
        {/if}
      </span>
    </span>
    <span class="name">{slice ? slice.name : (JOB[task.role] ?? `task ${task.id & 0xffff}`)}</span>
    <span class="foot">
      {#if task.ask}
        <span class="ask">Question</span>
      {:else if typing}
        <span class="typing" aria-label="writing"><i></i></span>
      {:else}
        <span class="status">{replaced ? 'Rejected' : STATUS[task.status]}</span>
      {/if}
      {#if task.session != null}<span class="sess">s{task.session}</span>{/if}
    </span>
  </span>
</button>

<style>
  .node {
    position: absolute;
    left: 0;
    top: 0;
    width: 184px;
    height: 76px;
    padding: 0;
    border: none;
    background: none;
    text-align: left;
    transition: transform 500ms var(--ease);
    animation: enter 420ms var(--ease) backwards;
  }
  @keyframes enter {
    from {
      opacity: 0;
    }
  }
  .inner {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    padding: 10px 12px;
    border-radius: var(--radius);
    background: var(--surface-2);
    border: 1px solid var(--border);
    transition: opacity 200ms var(--ease);
  }
  .node:hover .inner {
    border-color: var(--border-strong);
  }
  .node.selected .inner {
    border-color: var(--accent);
  }
  .node.queued .inner {
    border-style: dashed;
    background: var(--surface);
  }
  .node.queued .role,
  .node.queued .name {
    opacity: 0.6;
  }
  .node.running .inner {
    border-color: rgba(124, 156, 255, 0.55);
  }
  /* Pulse: an outline that grows and fades in a short 2-step burst, then rests; the steps sit
     on the shared 0.4s grid (align.js), so they cost no extra repaints (G3). */
  .node.running::before {
    content: '';
    position: absolute;
    inset: 0;
    border-radius: var(--radius);
    border: 1.5px solid var(--accent);
    opacity: 0;
    animation: pulse 2.4s steps(2) infinite;
  }
  .node.asking::before {
    border-color: var(--warning);
  }
  @keyframes pulse {
    from {
      transform: scale(1);
      opacity: 0.7;
    }
    33.3333%,
    to {
      transform: scale(1.08, 1.2);
      opacity: 0;
    }
  }
  .node.replaced {
    opacity: 0.55;
  }
  .node.failed .inner,
  .node.blocked .inner {
    border-color: rgba(240, 106, 106, 0.45);
  }
  .node.stalled .inner,
  .node.asking .inner {
    border-color: rgba(245, 183, 79, 0.55);
  }
  .top {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  .role {
    font-size: 11px;
    font-weight: 650;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--muted);
  }
  .name {
    font-weight: 560;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: 11px;
    color: var(--faint);
    height: 14px;
  }
  .node.running .status {
    color: var(--accent);
  }
  .node.done .status {
    color: var(--success);
  }
  .node.failed .status,
  .node.blocked .status {
    color: var(--danger);
  }
  .node.stalled .status {
    color: var(--warning);
  }
  .ask {
    color: var(--warning);
    font-weight: 600;
  }
  .sess {
    font-family: var(--mono);
  }
  .icon {
    width: 18px;
    height: 18px;
    display: grid;
    place-items: center;
  }
  svg {
    width: 18px;
    height: 18px;
    overflow: visible;
  }
  svg path {
    fill: none;
    stroke-width: 2;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  .check circle {
    fill: rgba(62, 207, 142, 0.16);
    stroke: none;
    transform-origin: center;
    animation: grow 380ms var(--ease) backwards;
  }
  .check path {
    stroke: var(--success);
  }
  /* "Draw" the check by growing it from its left end (transform only). */
  .check .wipe {
    transform-box: fill-box;
    transform-origin: left center;
    animation: draw 420ms 160ms var(--ease) backwards;
  }
  @keyframes draw {
    from {
      transform: scaleX(0);
      opacity: 0;
    }
    to {
      transform: scaleX(1);
      opacity: 1;
    }
  }
  @keyframes grow {
    from {
      transform: scale(0.2);
      opacity: 0;
    }
  }
  .x circle {
    fill: rgba(240, 106, 106, 0.16);
    stroke: none;
  }
  .x path {
    stroke: var(--danger);
    stroke-width: 1.8;
  }
  .clock circle,
  .clock path {
    fill: none;
    stroke: var(--warning);
    stroke-width: 1.6;
  }
  .spinner {
    width: 14px;
    height: 14px;
    border-radius: 50%;
    border: 2px solid rgba(124, 156, 255, 0.25);
    border-top-color: var(--accent);
    /* Stepped on the shared 0.4s grid (see align.js): 2.5 repaints a second (G3). */
    animation: spin 3.2s steps(8) infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
  .hollow {
    width: 10px;
    height: 10px;
    border-radius: 50%;
    border: 1.5px dashed var(--faint);
  }
  /* Three dim dots with one bright dot stepping across: one animation, 3 frames per cycle. */
  .typing {
    position: relative;
    display: inline-block;
    width: 21px;
    height: 5px;
    background: radial-gradient(circle at 2.5px 2.5px, rgba(124, 156, 255, 0.35) 2.5px, transparent 3px) 0 0 / 8px 5px
      repeat-x;
  }
  .typing i {
    position: absolute;
    left: 0;
    top: 0;
    width: 5px;
    height: 5px;
    border-radius: 50%;
    background: var(--accent);
    animation: scan 1.2s steps(3) infinite;
  }
  @keyframes scan {
    to {
      transform: translateX(24px);
    }
  }
</style>
