<script>
  import Ring from './Ring.svelte';
  import { store, progress, taskLabel, PHASE_LABEL, problem, settled } from './state.svelte.js';

  let { m, onfocus } = $props();

  const planner = $derived(m.tasks.findLast((t) => t.role === 'planner' && t.result));
  const asks = $derived(m.tasks.filter((t) => t.ask));
  const failed = $derived(
    problem(m.phase) && !m.cancelled ? m.tasks.findLast((t) => t.status === 'failed' || t.status === 'blocked') : null,
  );
  const terminal = $derived(settled(m.phase));
  const focused = $derived(store.selected === m.id);

  let rejecting = $state(false);
  let reason = $state('');
  let answers = $state({});
  let confirmCancel = $state(false);

  async function reject() {
    if (await store.act({ op: 'reject', mission: m.id, reason: reason.trim() }, '계획을 반려했어요. 다시 계획합니다')) {
      rejecting = false;
      reason = '';
    }
  }
  async function answer(t) {
    const text = (answers[t.id] ?? '').trim();
    if (text && (await store.act({ op: 'answer', task: t.id, text }, '답변을 보냈어요'))) delete answers[t.id];
  }
</script>

<article class="card" class:focused aria-label="미션 {m.id}: {m.title}">
  <header>
    <Ring value={progress(m)} size={30} stroke={3} done={m.phase === 'done'} blocked={problem(m.phase)} />
    <div class="head">
      <strong title={m.title}>{m.title}</strong>
      <span class="phase {m.phase}">
        {m.cancelled ? '취소됨' : PHASE_LABEL[m.phase]}{m.round > 0 ? `, ${m.round}회차` : ''}
        {#if m.kind === 'solo'}<span class="kind">단독 실행</span>{/if}
      </span>
    </div>
    <button class="btn sm ghost" onclick={onfocus} aria-pressed={focused}>{focused ? '그래프 보는 중' : '그래프 보기'}</button>
  </header>

  {#if m.phase === 'plan_review' && planner}
    <div class="body">
      <p>{planner.result.summary}</p>
      <ol>
        {#each m.slices as s, i (i)}
          <li><strong>{s.name}</strong>{#if s.files?.length}<span class="mono files">{s.files.join(', ')}</span>{/if}</li>
        {/each}
      </ol>
      {#if rejecting}
        <label class="field">
          <span>반려 사유 (다음 계획에 전달됩니다)</span>
          <textarea class="input" rows="2" bind:value={reason} placeholder="예: 테스트 먼저 작성하도록 나눠 주세요"></textarea>
        </label>
        <div class="row">
          <button class="btn sm" onclick={() => (rejecting = false)}>돌아가기</button>
          <button class="btn sm danger" onclick={reject}>반려하기</button>
        </div>
      {:else}
        <div class="row">
          <button class="btn sm primary" onclick={() => store.act({ op: 'approve', mission: m.id }, '계획을 승인했어요')}>승인</button>
          <button class="btn sm" onclick={() => (rejecting = true)}>반려…</button>
        </div>
      {/if}
    </div>
  {/if}

  {#each asks as t (t.id)}
    <div class="body ask">
      <p><strong>{taskLabel(m, t)}</strong>가 묻습니다</p>
      <p class="quote">{t.ask}</p>
      <div class="row">
        <input
          class="input"
          placeholder="답변 입력"
          bind:value={answers[t.id]}
          onkeydown={(e) => e.key === 'Enter' && !e.isComposing && answer(t)}
        />
        <button class="btn sm primary" disabled={!(answers[t.id] ?? '').trim()} onclick={() => answer(t)}>답변</button>
      </div>
    </div>
  {/each}

  {#if failed}
    <div class="body bad">
      <p>{taskLabel(m, failed)}에서 막혔어요</p>
      {#if failed.result?.summary}<p class="quote">{failed.result.summary}</p>{/if}
      <div class="row">
        <button class="btn sm primary" onclick={() => store.act({ op: 'retry', task: failed.id }, '다시 시도합니다')}>재시도</button>
      </div>
    </div>
  {/if}

  {#if m.phase === 'done'}
    <div class="body ok"><p>{m.tasks.findLast((t) => t.result?.summary)?.result.summary ?? '미션을 마쳤어요'}</p></div>
  {/if}

  {#if !terminal}
    <footer>
      {#if confirmCancel}
        <span>워커를 모두 멈출까요?</span>
        <button class="btn sm" onclick={() => (confirmCancel = false)}>계속 진행</button>
        <button class="btn sm danger" onclick={() => store.act({ op: 'cancel', mission: m.id }, '미션을 취소했어요')}>취소하기</button>
      {:else}
        <button class="btn sm ghost danger" onclick={() => (confirmCancel = true)}>미션 취소</button>
      {/if}
    </footer>
  {/if}
</article>

<style>
  .files {
    margin-left: var(--s2);
  }
  .card {
    display: grid;
    gap: var(--s3);
    padding: var(--s3) var(--s4);
    border: 1px solid var(--border-strong);
    border-radius: var(--radius);
    background: var(--surface);
    transition: border-color var(--dur-short) var(--ease);
  }
  .card.focused {
    border-color: var(--accent);
  }
  header {
    display: flex;
    align-items: center;
    gap: var(--s3);
  }
  .head {
    flex: 1;
    min-width: 0;
    display: grid;
  }
  .head strong {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .phase {
    font-size: 12px;
    color: var(--muted);
  }
  .phase.plan_review {
    color: var(--warning);
  }
  .phase.done {
    color: var(--success);
  }
  .phase.blocked, .phase.failed {
    color: var(--danger);
  }
  .kind {
    margin-left: var(--s2);
    padding: 1px var(--s1);
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
    color: var(--muted);
  }
  .body {
    display: grid;
    gap: var(--s2);
    padding: var(--s3);
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }
  .body.ask {
    background: var(--warning-tint);
  }
  .body.bad {
    background: var(--danger-tint);
  }
  .body.ok {
    background: var(--success-tint);
  }
  ol {
    margin: 0;
    padding-left: var(--s5);
    display: grid;
    gap: 2px;
  }
  .quote {
    color: var(--muted);
    overflow-wrap: anywhere;
  }
  .row {
    display: flex;
    gap: var(--s2);
    align-items: center;
  }
  footer {
    display: flex;
    gap: var(--s2);
    align-items: center;
    justify-content: flex-end;
    font-size: 13px;
    color: var(--muted);
  }
</style>
