<script>
  import Stepper from './Stepper.svelte';
  import Graph from './Graph.svelte';
  import { store, roleTaskPhase, taskLabel, shortId, ROLE_LABEL } from './state.svelte.js';

  let { m } = $props();

  const planner = $derived(m.tasks.findLast((t) => t.role === 'planner' && t.result));
  const asks = $derived(m.tasks.filter((t) => t.ask));
  const blocker = $derived(
    m.phase === 'blocked' ? m.tasks.findLast((t) => t.status === 'blocked' || t.status === 'failed') : null,
  );
  const blockedAt = $derived(blocker ? roleTaskPhase(blocker.role) : null);
  const terminal = $derived(m.phase === 'done' || m.phase === 'blocked');
  const counts = $derived.by(() => {
    const c = { running: 0, done: 0, total: m.tasks.length };
    for (const t of m.tasks) {
      if (t.status === 'running') c.running++;
      if (t.status === 'done') c.done++;
    }
    return c;
  });

  let confirmCancel = $state(false);
  $effect(() => {
    void m.id;
    confirmCancel = false;
  });
</script>

<svelte:window
  onkeydown={(e) => {
    if (e.key === 'Escape' && confirmCancel) {
      confirmCancel = false;
      e.preventDefault();
    }
  }}
/>

<section class="detail">
  <header class="head">
    <div class="title">
      <div class="label">Mission #{m.id}{m.isolate ? ' · isolated' : ''}</div>
      <h1 title={m.title}>{m.title}</h1>
      <div class="sub">
        <span class="mono">{m.cwd}</span>
        <span class="sep"></span>
        <span>{counts.done}/{counts.total} tasks done</span>
        {#if counts.running}<span class="sep"></span><span class="run">{counts.running} running</span>{/if}
        {#if m.ui_change}<span class="sep"></span><span>UI change</span>{/if}
      </div>
    </div>
    <div class="actions">
      {#if m.phase === 'plan_review'}
        <button class="btn" onclick={() => store.act({ op: 'reject', mission: m.id }, 'Plan rejected, re-planning')}>Reject</button>
        <button class="btn primary" onclick={() => store.act({ op: 'approve', mission: m.id }, 'Plan approved')}>Approve plan</button>
      {/if}
      {#if !terminal}
        <button class="btn danger" aria-expanded={confirmCancel} onclick={() => (confirmCancel = !confirmCancel)}>Cancel</button>
        {#if confirmCancel}
          <div class="confirm" role="group" aria-label="Confirm cancel">
            <button class="btn" onclick={() => (confirmCancel = false)}>Keep</button>
            <button class="btn danger" onclick={() => store.act({ op: 'cancel', mission: m.id }, 'Mission cancelled')}>Stop workers</button>
          </div>
        {/if}
      {/if}
    </div>
  </header>

  <div class="stepper">
    <Stepper phase={m.phase} round={m.round} {blockedAt} />
  </div>

  {#if m.phase === 'plan_review' && planner}
    <div class="card review">
      <div class="label">Plan awaiting your review</div>
      <p>{planner.result.summary}</p>
      <ol class="slices">
        {#each m.slices as s, i (i)}
          <li>
            <strong>{s.name}</strong>
            {#if s.files?.length}<span class="mono">{s.files.join(', ')}</span>{/if}
            {#if s.deps?.length}<span class="deps">after {s.deps.map((d) => m.slices[d]?.name ?? d).join(', ')}</span>{/if}
          </li>
        {/each}
      </ol>
    </div>
  {/if}

  {#if blocker}
    <div class="card bad">
      <div class="label">{m.cancelled ? 'Cancelled' : `Blocked at ${ROLE_LABEL[blocker.role]}`}</div>
      {#if m.cancelled}
        <p>You cancelled this mission.</p>
      {:else}
        <p>{blocker.result?.summary ?? ''}</p>
        {#each blocker.result?.blockers ?? [] as b, i (i)}<p class="mono">• {b}</p>{/each}
      {/if}
    </div>
  {/if}

  {#each asks as t (t.id)}
    <button class="card ask" onclick={() => (store.session = t.id)}>
      <div class="label">{taskLabel(m, t)} asks · task {shortId(t.id)}</div>
      <p>{t.ask}</p>
    </button>
  {/each}

  <div class="graph">
    {#if m.tasks.length}
      {#key m.id}<Graph mission={m} />{/key}
    {:else}
      <p class="empty">Waiting for the first worker…</p>
    {/if}
  </div>
</section>

<style>
  .detail {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: var(--s4);
    padding: var(--s5) var(--s6) var(--s5);
    min-height: 0;
  }
  .head {
    display: flex;
    justify-content: space-between;
    align-items: flex-start;
    gap: var(--s5);
  }
  .title {
    min-width: 0;
  }
  h1 {
    font-size: 22px;
    font-weight: 680;
    letter-spacing: -0.01em;
    margin: 2px 0 var(--s2);
    overflow-wrap: anywhere;
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
  }
  .sub {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--s2);
    color: var(--muted);
    font-size: 12px;
  }
  .sep {
    width: 3px;
    height: 3px;
    border-radius: 50%;
    background: var(--faint);
  }
  .run {
    color: var(--accent);
  }
  .actions {
    position: relative;
    display: flex;
    gap: var(--s2);
    flex: none;
  }
  /* Cancel confirmation floats under the button: the header never reflows. */
  .confirm {
    position: absolute;
    right: 0;
    top: calc(100% + var(--s2));
    z-index: 5;
    display: flex;
    gap: var(--s2);
    padding: var(--s2);
    border-radius: var(--radius-sm);
    background: var(--surface-3);
    border: 1px solid var(--border-strong);
    box-shadow: 0 10px 30px rgba(0, 0, 0, 0.35);
    white-space: nowrap;
  }
  .stepper {
    padding: var(--s4) var(--s5);
    border-radius: var(--radius);
    background: var(--surface);
    border: 1px solid var(--border);
  }
  .card {
    display: grid;
    gap: var(--s2);
    padding: var(--s4) var(--s5);
    border-radius: var(--radius);
    border: 1px solid var(--border);
    background: var(--surface);
    text-align: left;
    animation: rise 380ms var(--ease) backwards;
  }
  @keyframes rise {
    from {
      transform: translateY(6px);
      opacity: 0;
    }
  }
  .review {
    border-color: rgba(245, 183, 79, 0.35);
  }
  .review,
  .bad,
  .ask {
    max-height: 34vh;
    overflow: auto;
  }
  .review .label {
    color: var(--warning);
  }
  .bad {
    border-color: rgba(240, 106, 106, 0.35);
  }
  .bad .label {
    color: var(--danger);
  }
  .ask {
    width: 100%;
    border-color: rgba(245, 183, 79, 0.35);
    background: rgba(245, 183, 79, 0.05);
  }
  .slices {
    margin: 0;
    padding-left: 20px;
    display: grid;
    gap: 4px;
    color: var(--muted);
  }
  .slices strong {
    color: var(--text);
    font-weight: 560;
    margin-right: var(--s2);
  }
  .deps {
    margin-left: var(--s2);
    color: var(--warning);
    font-size: 12px;
  }
  .graph {
    position: relative;
    flex: 1;
    min-height: 0;
    overflow: hidden; /* Graph scrolls itself, fitted to this box */
    border-radius: var(--radius);
    border: 1px solid var(--border);
    background-color: var(--surface);
    background-image: radial-gradient(rgba(255, 255, 255, 0.05) 1px, transparent 1px);
    background-size: 22px 22px;
  }
  .empty {
    padding: var(--s6);
    color: var(--muted);
  }
</style>
