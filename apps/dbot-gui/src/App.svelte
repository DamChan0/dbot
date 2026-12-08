<script>
  import MissionList from './lib/MissionList.svelte';
  import MissionDetail from './lib/MissionDetail.svelte';
  import SessionPanel from './lib/SessionPanel.svelte';
  import Toasts from './lib/Toasts.svelte';
  import Confetti from './lib/Confetti.svelte';
  import { store, alerts } from './lib/state.svelte.js';

  const waiting = $derived(store.missions.reduce((n, m) => n + alerts(m), 0));
</script>

<div class="shell">
  <aside class="side">
    <div class="brand">
      <svg viewBox="0 0 1024 1024" width="26" height="26" aria-hidden="true">
        <rect x="64" y="64" width="896" height="896" rx="208" fill="#1a1e29" />
        <circle cx="300" cy="512" r="84" fill="#7c9cff" />
        <circle cx="724" cy="330" r="72" fill="#3ecf8e" />
        <circle cx="724" cy="694" r="72" fill="#3ecf8e" />
        <path d="M370 470C500 400 560 340 652 330M370 554C500 624 560 684 652 694" stroke="#8aa6ff" stroke-width="40" fill="none" stroke-linecap="round" />
      </svg>
      <span>Dbot</span>
      <span class="conn" class:on={store.connected} title={store.connected ? 'Connected to dbotd' : 'dbotd not reachable'}>
        <i></i>{store.connected ? store.backend : 'offline'}
      </span>
    </div>
    <div class="section">
      <span class="label">Missions</span>
      {#if waiting}<span class="waiting">{waiting} waiting</span>{/if}
    </div>
    <MissionList />
  </aside>

  <main>
    {#if store.current}
      <MissionDetail m={store.current} />
    {:else}
      <div class="blank">
        <h2>No mission selected</h2>
        <p>Create one with <code>dbot mission create "&lt;goal&gt;" --cwd &lt;repo&gt;</code>; it shows up here live.</p>
      </div>
    {/if}
  </main>

  {#if store.session != null}
    {#key store.session}
      <SessionPanel taskId={store.session} />
    {/key}
  {/if}
</div>

<Toasts />
<Confetti />

<style>
  .shell {
    display: flex;
    height: 100%;
  }
  .side {
    width: 300px;
    flex: none;
    display: flex;
    flex-direction: column;
    border-right: 1px solid var(--border);
    background: var(--surface);
    min-height: 0;
  }
  .brand {
    display: flex;
    align-items: center;
    gap: var(--s3);
    padding: var(--s5) var(--s5) var(--s4);
    font-size: 16px;
    font-weight: 700;
    letter-spacing: -0.01em;
  }
  .conn {
    margin-left: auto;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 11px;
    font-weight: 600;
    color: var(--faint);
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .conn i {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--danger);
  }
  .conn.on {
    color: var(--muted);
  }
  .conn.on i {
    background: var(--success);
  }
  .section {
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: var(--s2) var(--s5) var(--s2);
  }
  .waiting {
    font-size: 11px;
    font-weight: 600;
    color: var(--warning);
  }
  main {
    flex: 1;
    min-width: 0;
    display: flex;
    min-height: 0;
  }
  .blank {
    margin: auto;
    text-align: center;
    display: grid;
    gap: var(--s2);
    color: var(--muted);
  }
  .blank h2 {
    color: var(--text);
    font-size: 18px;
  }
  .blank code {
    font-family: var(--mono);
    font-size: 12px;
    color: var(--text);
  }
</style>
