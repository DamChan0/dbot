<script>
  import Rail from './lib/Rail.svelte';
  import Chat from './lib/Chat.svelte';
  import FlowPane from './lib/FlowPane.svelte';
  import MissionCard from './lib/MissionCard.svelte';
  import SessionForm from './lib/SessionForm.svelte';
  import SessionPanel from './lib/SessionPanel.svelte';
  import Toasts from './lib/Toasts.svelte';
  import Confetti from './lib/Confetti.svelte';
  import { store } from './lib/state.svelte.js';

  /** 'new' | 'edit' | null: the session sheet. */
  let sheet = $state(null);
  let graphOpen = $state(true);

  const ws = $derived(store.workspace(store.ws));
  const stale = $derived(!store.connected && store.lastSync > 0);

  function focusMission(id) {
    store.select(id);
    graphOpen = true;
  }
</script>

<svelte:window
  onkeydown={(e) => {
    if (e.key === 'Escape' && sheet) {
      sheet = null;
      e.preventDefault();
    }
  }}
/>

<div class="shell">
  <Rail onnew={() => (sheet = 'new')} />

  <main class:stale inert={stale}>
    {#if ws}
      {#key ws.id}
        <Chat
          {ws}
          {graphOpen}
          ontoggle={() => (graphOpen = !graphOpen)}
          onedit={() => (sheet = 'edit')}
          onfocusmission={focusMission}
        />
      {/key}
      {#if graphOpen}<FlowPane />{/if}
    {:else if store.standaloneRuns.length}
      <section class="first standalone" aria-label="단독 실행">
        <h1>단독 실행</h1>
        {#each Array.from(store.standaloneRuns).reverse() as m (m.id)}
          <MissionCard {m} onfocus={() => focusMission(m.id)} />
        {/each}
      </section>
      <FlowPane />
    {:else}
      <div class="first">
        <h1>첫 세션을 만들어 볼까요</h1>
        <p>
          세션은 폴더 하나에 BOT 하나가 붙은 작업 공간이에요. 폴더를 고르고 BOT에게 말을 걸면, BOT이 계획을 세우고 워커들이 나눠서 일합니다.
        </p>
        {#if !store.connected}
          <p class="warn" role="status">
            {store.engine.state === 'starting' ? '엔진을 시작하는 중이에요…' : '엔진에 연결되지 않았어요. 왼쪽 아래 상태에서 엔진을 시작할 수 있습니다.'}
          </p>
        {/if}
        <SessionForm />
      </div>
    {/if}
  </main>

  {#if stale}
    <div class="stale-note" role="status">연결 끊김, 마지막 갱신 {new Date(store.lastSync).toLocaleTimeString('ko-KR')}</div>
  {/if}

  {#if sheet}
    <!-- svelte-ignore a11y_click_events_have_key_events -->
    <div class="scrim" role="presentation" onclick={(e) => e.target === e.currentTarget && (sheet = null)}>
      <div class="sheet" role="dialog" aria-modal="true" aria-label={sheet === 'edit' ? '세션 설정' : '새 세션'}>
        <h2>{sheet === 'edit' ? '세션 설정' : '새 세션'}</h2>
        {#if sheet === 'edit' && ws}
          <SessionForm {ws} oncancel={() => (sheet = null)} oncreated={() => (sheet = null)} />
        {:else}
          <SessionForm oncancel={() => (sheet = null)} oncreated={() => (sheet = null)} />
        {/if}
      </div>
    </div>
  {/if}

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
    position: relative;
    display: flex;
    height: 100%;
    overflow: hidden;
  }
  main {
    flex: 1;
    min-width: 0;
    display: flex;
    min-height: 0;
    transition: opacity var(--dur-short) var(--ease);
  }
  /* The engine is gone: what is shown may be out of date. */
  main.stale {
    opacity: 0.5;
  }
  .stale-note {
    position: fixed;
    bottom: var(--s3);
    right: var(--s5);
    z-index: 15;
    padding: 2px var(--s3);
    border-radius: 999px;
    background: var(--surface-3);
    border: 1px solid var(--border-strong);
    color: var(--warning);
    font-size: 12px;
  }
  .first {
    width: min(520px, 100%);
    margin: auto;
    display: grid;
    gap: var(--s3);
    padding: var(--s6) var(--s5);
    overflow-y: auto;
    max-height: 100%;
    color: var(--muted);
  }
  .standalone {
    flex: 1;
    margin: 0;
    align-content: start;
    min-width: 0;
  }
  .first h1 {
    font-size: 24px;
    color: var(--text);
  }
  .warn {
    color: var(--warning);
  }
  /* Scrim and centring box in one: the sheet never needs a viewport-unit width. */
  .scrim {
    position: fixed;
    inset: 0;
    z-index: 30;
    display: grid;
    place-items: center;
    padding: var(--s5);
    background: var(--scrim);
    animation: fade var(--dur-short) var(--ease) both;
  }
  .sheet {
    width: min(520px, 100%);
    max-height: 100%;
    overflow-y: auto;
    display: grid;
    gap: var(--s4);
    padding: var(--s5);
    border: 1px solid var(--border-strong);
    border-radius: var(--radius);
    background: var(--surface);
    color: var(--text);
    animation: sheet var(--dur-short) var(--spring) both;
  }
  .sheet h2 {
    font-size: 18px;
  }
  @keyframes fade {
    from {
      opacity: 0;
    }
  }
  @keyframes sheet {
    from {
      opacity: 0;
      transform: translateY(12px) scale(0.98);
    }
  }
</style>
