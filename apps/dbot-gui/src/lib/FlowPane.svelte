<script>
  import MissionDetail from './MissionDetail.svelte';
  import { store, PHASE_LABEL } from './state.svelte.js';

  // The chat header toggles this pane; nothing else closes it.
  const ms = $derived([...store.wsMissions].reverse());
</script>

<aside class="flow" aria-label="미션 흐름">
  <header>
    {#if ms.length > 0}
      <label class="pick">
        <span class="sr">미션 선택</span>
        <select class="input" value={store.selected} onchange={(e) => store.select(Number(e.currentTarget.value))}>
          {#each ms as m (m.id)}
            <option value={m.id}>{m.kind === 'solo' ? '단독 ' : ''}#{m.id} {m.title} ({m.cancelled ? '취소됨' : PHASE_LABEL[m.phase]})</option>
          {/each}
        </select>
      </label>
    {:else}
      <span class="none">미션</span>
    {/if}
  </header>
  {#if store.current && store.current.workspace === store.ws}
    <MissionDetail m={store.current} />
  {:else}
    <div class="blank">
      <h2>아직 그려진 흐름이 없어요</h2>
      <p>BOT에게 일을 시키면 계획, 조사, 구현, 검증 단계가 여기에 그래프로 나타납니다.</p>
    </div>
  {/if}
</aside>

<style>
  .flow {
    position: relative;
    flex: 1.15;
    min-width: 0;
    display: flex;
    flex-direction: column;
    min-height: 0;
    border-left: 1px solid var(--border);
    background: var(--bg);
    animation: enter var(--dur-short) var(--ease) both;
  }
  header {
    display: flex;
    align-items: center;
    gap: var(--s2);
    padding: var(--s3) var(--s4) 0;
  }
  .pick {
    flex: 1;
    min-width: 0;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
  .none {
    flex: 1;
    color: var(--muted);
    font-size: 13px;
  }
  .blank {
    margin: auto;
    max-width: 320px;
    display: grid;
    gap: var(--s2);
    padding: var(--s5);
    text-align: center;
    color: var(--muted);
  }
  .blank h2 {
    font-size: 16px;
    color: var(--text);
  }
  @keyframes enter {
    from {
      opacity: 0;
      transform: translateX(16px);
    }
  }
</style>
