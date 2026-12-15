<script>
  import UsageMeter from './UsageMeter.svelte';
  import { store, alerts } from './state.svelte.js';
  import { inView } from './inView.js';
  import appIcon from '../../app-icon.svg';

  let { onnew } = $props();

  let settings = $state(false);
  const tail = (p) => p.split('/').filter(Boolean).slice(-2).join('/');
  const need = (id) => store.missions.filter((m) => m.workspace === id).reduce((n, m) => n + alerts(m), 0);

  const status = $derived(
    store.engine.state === 'starting'
      ? ['wait', '엔진을 시작하는 중']
      : store.connected
        ? ['on', `엔진 연결됨 (${store.backend})`]
        : ['off', '엔진에 연결되지 않음'],
  );

  async function toggleFake() {
    const next = !store.fake;
    localStorage.setItem('dbot.fake', next ? '1' : '0');
    store.fake = next;
    await store.restartEngine(next);
    if (store.engine.state === 'failed') store.toast(store.engine.error, 'error');
  }
</script>

<aside class="rail">
  <div class="brand">
    <img src={appIcon} width="24" height="24" alt="" />
    <span>Dbot</span>
  </div>

  <div class="head">
    <h2>세션</h2>
    <button class="btn sm primary" onclick={onnew}>새 세션</button>
  </div>

  <nav class="list" aria-label="Dbot 세션">
    {#if store.standaloneRuns.length}
      {@const n = need(null)}
      <button class="item" class:active={store.ws == null} aria-current={store.ws == null} onclick={() => store.selectWs(null)}>
        <span class="name">단독 실행</span>
        {#if n > 0}<span class="alert" aria-label="내 확인이 필요한 항목 {n}개">{n}</span>{/if}
      </button>
    {/if}
    {#each store.workspaces as w (w.id)}
      {@const n = need(w.id)}
      <button class="item" class:active={store.ws === w.id} aria-current={store.ws === w.id} onclick={() => store.selectWs(w.id)}>
        <span class="meta">
          <span class="name" title={w.name}>{w.name}</span>
          <span class="sub mono" title={w.cwd}>{tail(w.cwd)}</span>
        </span>
        {#if w.busy}<span class="busy" title="BOT이 일하는 중" use:inView><i></i></span>{/if}
        {#if n > 0}<span class="alert" aria-label="내 확인이 필요한 항목 {n}개">{n}</span>{/if}
      </button>
    {:else}
      <p class="empty">아직 세션이 없어요. 새 세션을 만들면 여기에 쌓입니다.</p>
    {/each}
  </nav>

  <UsageMeter />

  <div class="engine">
    <button class="state {status[0]}" aria-expanded={settings} onclick={() => (settings = !settings)}>
      <i aria-hidden="true"></i>{status[1]}
    </button>
    {#if settings}
      <div class="pop" role="group" aria-label="엔진 설정">
        <label class="check"><input type="checkbox" checked={store.fake} onchange={toggleFake} /> 가짜 워커 모드 (테스트용)</label>
        <p>앱이 시작한 엔진만 바뀝니다. 바꾸면 엔진을 다시 시작합니다.</p>
        {#if store.engine.state === 'failed'}<p class="err">{store.engine.error}</p>{/if}
        <button class="btn sm" onclick={() => store.startEngine(store.fake)}>엔진 시작</button>
      </div>
    {/if}
  </div>
</aside>

<style>
  .rail {
    position: relative;
    width: 264px;
    flex: none;
    display: flex;
    flex-direction: column;
    min-height: 0;
    border-right: 1px solid var(--border);
    background: var(--surface);
  }
  .brand {
    display: flex;
    align-items: center;
    gap: var(--s3);
    padding: var(--s5) var(--s5) var(--s3);
    font-size: 16px;
    font-weight: 700;
  }
  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: var(--s2) var(--s4) var(--s2) var(--s5);
  }
  h2 {
    font-size: 13px;
    font-weight: 600;
    color: var(--muted);
  }
  .list {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: var(--s1);
    padding: 0 var(--s3) var(--s3);
  }
  .item {
    display: flex;
    align-items: center;
    gap: var(--s2);
    padding: var(--s2) var(--s3);
    border: 1px solid transparent;
    border-radius: var(--radius-sm);
    background: none;
    text-align: left;
    transition:
      background-color var(--dur-micro) var(--ease),
      transform var(--dur-short) var(--spring);
  }
  .item:hover {
    background: var(--surface-2);
    transform: translateX(2px);
  }
  .item:active {
    transform: scale(0.98);
  }
  .item.active {
    background: var(--surface-3);
    border-color: var(--border-strong);
  }
  .meta {
    flex: 1;
    min-width: 0;
    display: grid;
  }
  .name {
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sub {
    color: var(--faint);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .alert {
    min-width: 20px;
    padding: 0 var(--s2);
    border-radius: 999px;
    background: var(--warning);
    color: var(--on-accent);
    font-size: 12px;
    font-weight: 700;
    text-align: center;
  }
  /* A busy lead: one dot that steps through three positions (cheap to repaint). */
  .busy {
    position: relative;
    width: 21px;
    height: 5px;
    background: radial-gradient(circle at 2.5px 2.5px, var(--faint) 2.5px, transparent 3px) 0 0 / 8px 5px repeat-x;
  }
  .busy i {
    position: absolute;
    left: 0;
    width: 5px;
    height: 5px;
    border-radius: 50%;
    background: var(--success);
    animation: scan 1.2s steps(3) infinite;
  }
  @keyframes scan {
    to {
      transform: translateX(24px);
    }
  }
  .empty {
    padding: var(--s3);
    color: var(--faint);
    font-size: 13px;
  }
  .engine {
    position: relative;
    border-top: 1px solid var(--border);
    padding: var(--s2) var(--s3);
  }
  .state {
    display: flex;
    align-items: center;
    gap: var(--s2);
    width: 100%;
    padding: var(--s2);
    border: 0;
    border-radius: var(--radius-sm);
    background: none;
    color: var(--muted);
    font-size: 13px;
    text-align: left;
    transition: background-color var(--dur-micro) var(--ease);
  }
  .state:hover {
    background: var(--surface-2);
  }
  .state i {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--faint);
  }
  .state.on i {
    background: var(--success);
  }
  .state.off i {
    background: var(--danger);
  }
  .state.wait i {
    background: var(--warning);
  }
  .pop {
    position: absolute;
    left: var(--s3);
    right: var(--s3);
    bottom: calc(100% + var(--s1));
    display: grid;
    gap: var(--s2);
    padding: var(--s3);
    border: 1px solid var(--border-strong);
    border-radius: var(--radius);
    background: var(--surface-3);
    font-size: 13px;
    animation: pop var(--dur-short) var(--spring) both;
  }
  .pop p {
    color: var(--muted);
    font-size: 12px;
  }
  .pop .err {
    color: var(--danger);
  }
  .check {
    display: flex;
    gap: var(--s2);
    align-items: center;
    cursor: pointer;
  }
  @keyframes pop {
    from {
      opacity: 0;
      transform: translateY(6px) scale(0.98);
    }
  }
</style>
