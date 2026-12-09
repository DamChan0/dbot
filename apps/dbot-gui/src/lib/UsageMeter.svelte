<script>
  import { store } from './state.svelte.js';

  const items = $derived(store.usage?.items ?? []);
  const level = (p) => (p >= 90 ? 'high' : p >= 70 ? 'mid' : 'low');

  /** "3시간 12분 후" from a ms timestamp, measured against the moment of the last fetch. */
  function reset(ms, at) {
    if (!ms) return '';
    const min = Math.max(0, Math.round((ms - at) / 60000));
    if (min < 60) return `${min}분 후 초기화`;
    if (min < 60 * 24) return `${Math.floor(min / 60)}시간 ${min % 60}분 후 초기화`;
    return `${Math.floor(min / 1440)}일 ${Math.floor((min % 1440) / 60)}시간 후 초기화`;
  }
</script>

<section class="usage" aria-label="AI 사용량">
  <div class="top">
    <h2>AI 사용량</h2>
    <button class="btn sm ghost" disabled={store.usageBusy || !store.connected} onclick={() => store.loadUsage(true)}>
      {store.usageBusy ? '불러오는 중' : '새로고침'}
    </button>
  </div>
  {#if !store.usage}
    <p class="hint">{store.connected ? '불러오는 중…' : '엔진에 연결되면 표시됩니다'}</p>
  {:else if store.usage.error}
    <p class="hint">사용량을 가져오지 못했어요. `omp`가 설치되어 있는지 확인해 주세요.</p>
  {:else if items.length === 0}
    <p class="hint">연결된 AI 계정의 한도가 없습니다.</p>
  {:else}
    <ul>
      {#each items as it, i (i)}
        {@const p = Math.max(0, Math.min(100, Math.round(it.used)))}
        <li>
          <div class="line">
            <span class="name" title="{it.provider} {it.label}{it.account ? ` (${it.account})` : ''}">{it.label}</span>
            <span class="pct {level(p)}">{p}%</span>
          </div>
          <div class="bar" role="progressbar" aria-valuenow={p} aria-valuemin="0" aria-valuemax="100" aria-label={it.label}>
            <i class={level(p)} style="transform: scaleX({p / 100})"></i>
          </div>
          <div class="sub">{it.provider}{it.account ? ` ${it.account.split('@')[0]}` : ''}{it.resets_at ? `, ${reset(it.resets_at, store.usage.at)}` : ''}</div>
        </li>
      {/each}
    </ul>
  {/if}
</section>

<style>
  .usage {
    display: grid;
    gap: var(--s2);
    padding: var(--s3) var(--s4) var(--s4);
    border-top: 1px solid var(--border);
  }
  .top {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  h2 {
    font-size: 13px;
    font-weight: 600;
    color: var(--muted);
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--s3);
    max-height: 360px;
    overflow-y: auto;
  }
  .line {
    display: flex;
    justify-content: space-between;
    gap: var(--s2);
    font-size: 13px;
  }
  .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .pct {
    font-variant-numeric: tabular-nums;
    font-weight: 600;
  }
  .bar {
    height: 4px;
    margin: 4px 0 2px;
    border-radius: 2px;
    background: var(--surface-3);
    overflow: hidden;
  }
  .bar i {
    display: block;
    height: 100%;
    transform-origin: left;
    background: var(--success);
    transition: transform var(--dur-short) var(--ease);
  }
  .bar i.mid,
  .pct.mid {
    background: var(--warning);
  }
  .bar i.high,
  .pct.high {
    background: var(--danger);
  }
  .pct.low,
  .pct.mid,
  .pct.high {
    background: none;
  }
  .pct.mid {
    color: var(--warning);
  }
  .pct.high {
    color: var(--danger);
  }
  .sub {
    font-size: 11px;
    color: var(--faint);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .hint {
    font-size: 12px;
    color: var(--faint);
  }
</style>
