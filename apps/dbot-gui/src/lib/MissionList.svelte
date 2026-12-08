<script>
  import Ring from './Ring.svelte';
  import { store, alerts, isLive, progress, PHASE_LABEL } from './state.svelte.js';

  // Newest first.
  const missions = $derived([...store.missions].reverse());
</script>

<nav class="list" aria-label="Missions">
  {#each missions as m (m.id)}
    {@const n = alerts(m)}
    <button
      class="item"
      class:active={store.selected === m.id}
      onclick={() => {
        store.selected = m.id;
        store.session = null;
      }}
    >
      <Ring value={progress(m)} done={m.phase === 'done'} blocked={m.phase === 'blocked'} />
      <div class="meta">
        <div class="title" title={m.title}>{m.title}</div>
        <div class="sub">
          <span class="phase {m.phase}">{m.cancelled ? 'Cancelled' : PHASE_LABEL[m.phase]}</span>
          {#if m.round > 0}<span class="dot">·</span><span>round {m.round}</span>{/if}
          <span class="dot">·</span><span>#{m.id}</span>
        </div>
      </div>
      <div class="badges">
        {#if isLive(m)}
          <span class="live"><i></i>Live</span>
        {/if}
        {#if n > 0}
          {#key n}<span class="alert" aria-label="{n} waiting for you">{n}</span>{/key}
        {/if}
      </div>
    </button>
  {:else}
    <div class="empty">
      <p>No missions yet.</p>
      <code>dbot mission create "…" --cwd .</code>
    </div>
  {/each}
</nav>

<style>
  .list {
    display: flex;
    flex-direction: column;
    gap: var(--s1);
    padding: 0 var(--s3) var(--s4);
    overflow-y: auto;
  }
  .item {
    display: flex;
    align-items: center;
    gap: var(--s3);
    width: 100%;
    padding: var(--s3);
    border: 1px solid transparent;
    border-radius: var(--radius);
    background: transparent;
    text-align: left;
    position: relative;
  }
  .item::before {
    content: '';
    position: absolute;
    inset: 0;
    border-radius: inherit;
    background: var(--surface-2);
    opacity: 0;
    transition: opacity 160ms var(--ease);
  }
  .item:hover::before {
    opacity: 0.6;
  }
  .item.active::before {
    opacity: 1;
  }
  .item.active {
    border-color: var(--border);
  }
  .item > :global(*) {
    position: relative;
  }
  .meta {
    min-width: 0;
    flex: 1;
  }
  .title {
    font-weight: 550;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .sub {
    display: flex;
    gap: 6px;
    font-size: 12px;
    color: var(--faint);
  }
  .phase {
    color: var(--muted);
  }
  .phase.plan_review {
    color: var(--warning);
  }
  .phase.done {
    color: var(--success);
  }
  .phase.blocked {
    color: var(--danger);
  }
  .badges {
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    gap: 6px;
  }
  .live {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 2px 8px 2px 6px;
    border-radius: 999px;
    background: rgba(240, 106, 106, 0.12);
    color: #ff8f8f;
    font-size: 10px;
    font-weight: 700;
    letter-spacing: 0.06em;
    text-transform: uppercase;
  }
  .live i {
    position: relative;
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: currentColor;
  }
  .live i::after {
    content: '';
    position: absolute;
    inset: 0;
    border-radius: 50%;
    background: currentColor;
    animation: live 1.6s var(--ease) infinite;
  }
  @keyframes live {
    from {
      transform: scale(1);
      opacity: 0.7;
    }
    to {
      transform: scale(3);
      opacity: 0;
    }
  }
  .alert {
    min-width: 18px;
    height: 18px;
    padding: 0 5px;
    border-radius: 999px;
    background: var(--warning);
    color: #1b1404;
    font-size: 11px;
    font-weight: 700;
    display: grid;
    place-items: center;
    animation: pop 420ms var(--ease);
  }
  @keyframes pop {
    0% {
      transform: scale(0.3);
      opacity: 0;
    }
    60% {
      transform: scale(1.15);
      opacity: 1;
    }
    100% {
      transform: scale(1);
    }
  }
  .empty {
    padding: var(--s5) var(--s3);
    color: var(--muted);
    display: grid;
    gap: var(--s2);
  }
  .empty code {
    font-family: var(--mono);
    font-size: 11px;
    color: var(--faint);
  }
</style>
