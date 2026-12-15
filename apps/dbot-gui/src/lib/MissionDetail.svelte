<script>
  import Stepper from './Stepper.svelte';
  import Graph from './Graph.svelte';
  import { store, roleTaskPhase, taskLabel, shortId, ROLE_LABEL, problem, settled } from './state.svelte.js';

  let { m } = $props();

  const planner = $derived(m.tasks.findLast((t) => t.role === 'planner' && t.result));
  const asks = $derived(m.tasks.filter((t) => t.ask));
  const blocker = $derived(
    problem(m.phase) ? m.tasks.findLast((t) => t.status === 'blocked' || t.status === 'failed') : null,
  );
  const blockedAt = $derived(blocker ? roleTaskPhase(blocker.role) : null);
  const terminal = $derived(settled(m.phase));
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
      <div class="label">{m.kind === 'solo' ? '단독 실행' : '미션'} #{m.id}</div>
      <h1 title={m.title}>{m.title}</h1>
      <div class="sub">
        <span class="mono">{m.cwd}</span>
        <span>작업 {counts.done}/{counts.total} 완료</span>
        {#if counts.running}<span class="run">{counts.running}개 실행 중</span>{/if}
        {#if m.ui_change}<span>UI 변경 포함</span>{/if}
      </div>
    </div>
    <div class="actions">
      {#if m.phase === 'plan_review'}
        <button class="btn" onclick={() => store.act({ op: 'reject', mission: m.id }, '계획을 반려했어요. 다시 계획합니다')}>반려</button>
        <button class="btn primary" onclick={() => store.act({ op: 'approve', mission: m.id }, '계획을 승인했어요')}>계획 승인</button>
      {/if}
      {#if !terminal}
        <button class="btn danger" aria-expanded={confirmCancel} onclick={() => (confirmCancel = !confirmCancel)}>취소</button>
        {#if confirmCancel}
          <div class="confirm" role="group" aria-label="취소 확인">
            <button class="btn" onclick={() => (confirmCancel = false)}>계속 진행</button>
            <button class="btn danger" onclick={() => store.act({ op: 'cancel', mission: m.id }, '미션을 취소했어요')}>워커 멈추기</button>
          </div>
        {/if}
      {/if}
    </div>
  </header>

  {#if m.kind !== 'solo'}
    <div class="stepper">
      <Stepper phase={m.phase} round={m.round} {blockedAt} />
    </div>
  {/if}

  {#if m.phase === 'plan_review' && planner}
    <div class="card review">
      <div class="label">승인을 기다리는 계획</div>
      <p>{planner.result.summary}</p>
      <ol class="slices">
        {#each m.slices as s, i (i)}
          <li>
            <strong>{s.name}</strong>
            {#if s.files?.length}<span class="mono">{s.files.join(', ')}</span>{/if}
            {#if s.deps?.length}<span class="deps">선행: {s.deps.map((d) => m.slices[d]?.name ?? d).join(', ')}</span>{/if}
          </li>
        {/each}
      </ol>
    </div>
  {/if}

  {#if blocker}
    <div class="card bad">
      <div class="label">{m.cancelled ? '취소됨' : `${ROLE_LABEL[blocker.role]} 단계에서 막힘`}</div>
      {#if m.cancelled}
        <p>직접 취소한 미션입니다.</p>
      {:else}
        <p>{blocker.result?.summary ?? ''}</p>
        {#each blocker.result?.blockers ?? [] as b, i (i)}<p class="mono">- {b}</p>{/each}
      {/if}
    </div>
  {/if}

  {#each asks as t (t.id)}
    <button class="card ask" onclick={() => (store.session = t.id)}>
      <div class="label">{taskLabel(m, t)}의 질문, 작업 {shortId(t.id)}</div>
      <p>{t.ask}</p>
    </button>
  {/each}

  <div class="graph">
    {#if m.tasks.length}
      {#key m.id}<Graph mission={m} />{/key}
    {:else}
      <p class="empty">첫 워커를 기다리는 중…</p>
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
  .sub > span + span {
    margin-left: var(--s2);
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
    box-shadow: 0 10px 30px var(--scrim);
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
    border-color: var(--warning-line);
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
    border-color: var(--danger-line);
  }
  .bad .label {
    color: var(--danger);
  }
  .ask {
    width: 100%;
    border-color: var(--warning-line);
    background: var(--warning-wash);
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
    background-image: radial-gradient(var(--grid-dot) 1px, transparent 1px);
    background-size: 22px 22px;
  }
  .empty {
    padding: var(--s6);
    color: var(--muted);
  }
</style>
