<script>
  import { invoke } from '@tauri-apps/api/core';
  import { fly } from 'svelte/transition';
  import AttachmentDraft from './AttachmentDraft.svelte';
  import AttachmentList from './AttachmentList.svelte';
  import { store, ROLE_LABEL, STATUS_LABEL, decodeB64, plainTail, isFinished, narrow, reducedMotion, shortId } from './state.svelte.js';

  let { taskId } = $props();
  const task = $derived(store.task(taskId));
  const mission = $derived(store.mission(taskId >>> 16));
  let tab = $state('output');
  let output = $state(null); // null = loading
  let prompt = $state(null);
  let answer = $state('');
  let message = $state('');
  let files = $state([]);
  let draft = $state();
  let composer = $state();
  let dragging = $state(false);
  let sending = $state(false);
  let outEl = $state();

  // Output: fetched on open, then again whenever the daemon reports new output for
  // this session (throttled server-side) or the task finishes. No timers.
  const session = $derived(task?.session);
  const typing = $derived(session != null && store.typing[session]);
  const finished = $derived(task && isFinished(task.status));
  $effect(() => {
    void typing;
    void finished;
    if (tab !== 'output' || session == null) return;
    let stale = false;
    // Not via store.act: a session gone after a restart or a finished mission is no toast.
    invoke('request', { req: { op: 'tail', session } })
      .then((r) => {
        if (stale) return;
        output = plainTail(decodeB64(r.bytes));
        queueMicrotask(() => outEl && (outEl.scrollTop = outEl.scrollHeight));
      })
      .catch((e) => {
        if (!stale) output = String(e);
      });
    return () => (stale = true);
  });
  $effect(() => {
    if (tab !== 'prompt' || !task) return;
    prompt = null;
    invoke('prompt', { mission: taskId >>> 16, task: taskId })
      .then((p) => (prompt = p))
      .catch((e) => (prompt = String(e)));
  });

  function highlight(json) {
    const esc = json.replace(/&/g, '&amp;').replace(/</g, '&lt;');
    return esc.replace(
      /("(?:\\.|[^"\\])*")(\s*:)?|\b(true|false|null)\b|(-?\d+(?:\.\d+)?)/g,
      (m, str, colon, lit, num) =>
        str
          ? `<span class="${colon ? 'k' : 's'}">${str}</span>${colon ?? ''}`
          : lit
            ? `<span class="l">${lit}</span>`
            : `<span class="n">${num}</span>`,
    );
  }

  async function send() {
    const text = answer.trim();
    if (!text) return;
    if (await store.act({ op: 'answer', task: taskId, text }, '답변을 보냈어요')) answer = '';
  }

  async function sendInbox(e) {
    e.preventDefault();
    const text = message.trim();
    if (sending || (!text && !files.length)) return;
    sending = true;
    try {
      if (await store.act({ op: 'send', task: taskId, text, files: [...files] }, '받은편지함에 보냈어요')) {
        message = '';
        files = [];
      }
    } finally {
      sending = false;
    }
  }

  const TABS = [
    ['output', '출력'],
    ['prompt', '프롬프트'],
    ['result', '결과'],
  ];
  const close = () => (store.session = null);

  /** Arrow keys move between tabs (roving tabindex). */
  function roving(e) {
    const d = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    if (!d) return;
    const i = TABS.findIndex(([id]) => id === tab);
    tab = TABS[(i + d + TABS.length) % TABS.length][0];
    const list = e.currentTarget.parentElement;
    queueMicrotask(() => list.querySelector('[aria-selected="true"]')?.focus());
  }

  /** Esc closes the panel, unless a pop-up inside it is handling the key. */
  function esc(e) {
    if (e.key === 'Escape' && !e.defaultPrevented) close();
  }
</script>

<svelte:window onkeydown={esc} />

{#if task}
  <aside class="panel" class:overlay={narrow.current} transition:fly={{ x: 40, duration: reducedMotion.current ? 0 : 260 }}>
    <header>
      <div>
        <div class="label mission" title={mission?.title}>{mission?.title}</div>
        <h2>
          {ROLE_LABEL[task.role]}
          {#if task.slice != null}<span class="slice">{mission?.slices[task.slice]?.name ?? `슬라이스 ${task.slice}`}</span>{/if}
        </h2>
        <div class="meta">
          <span class="pill {task.status}">{STATUS_LABEL[task.status]}</span>
          <span>작업 #{shortId(task.id)}</span>
          {#if task.session != null}<span>세션 {task.session}</span>{/if}
          {#if task.backend}<span>{task.backend}</span>{/if}
          <span>라운드 {task.round}</span>
        </div>
      </div>
      <button class="close" onclick={close} aria-label="닫기">
        <svg viewBox="0 0 16 16"><path d="M4 4l8 8M12 4l-8 8" /></svg>
      </button>
    </header>

    {#if task.ask}
      <div class="ask">
        <div class="label">워커의 질문</div>
        <p>{task.ask}</p>
        <textarea bind:value={answer} rows="3" placeholder="답변은 워커의 터미널에 그대로 입력돼요"></textarea>
        <button class="btn primary" onclick={send} disabled={!answer.trim()}>답변 보내기</button>
      </div>
    {/if}

    {#if task.status === 'running' && store.connected}
      <form class="inbox" class:dragging bind:this={composer} aria-label="워커 받은편지함" inert={sending} onsubmit={sendInbox}>
        <textarea bind:value={message} rows="2" aria-label="워커에게 보낼 메시지" placeholder="워커 받은편지함에 메시지 보내기" onpaste={(e) => draft.paste(e)}></textarea>
        <AttachmentDraft bind:this={draft} bind:files bind:dragging cwd={mission?.cwd} region={composer} />
        <div class="inbox-actions">
          <button class="btn sm ghost" type="button" onclick={() => draft.pick()}>파일 첨부</button>
          <button class="btn sm primary" type="submit" disabled={!message.trim() && !files.length}>보내기</button>
        </div>
      </form>
    {/if}

    <div class="tabs" role="tablist" aria-label="세션 보기">
      {#each TABS as [id, label] (id)}
        <button role="tab" aria-selected={tab === id} tabindex={tab === id ? 0 : -1} class:on={tab === id} onclick={() => (tab = id)} onkeydown={roving}>{label}</button>
      {/each}
    </div>

    <div class="body">
      {#if tab === 'output'}
        {#if task.backend === 'orca'}
          <p class="note">이 워커는 Orca 터미널 탭에서 실행 중이라 출력은 그쪽에 있어요.</p>
          {#if task.session != null}
            <button class="btn open" onclick={() => store.act({ op: 'open', session: task.session })}>Orca에서 열기</button>
          {/if}
        {:else if task.session == null}
          <p class="note">아직 시작하지 않았어요.</p>
        {:else if output == null}
          <div class="skeleton" aria-label="출력 불러오는 중">
            {#each [92, 74, 86, 58, 80, 66, 90, 40] as w, i (i)}<span style="width:{w}%"></span>{/each}
          </div>
        {:else if output === ''}
          <p class="note">{finished ? '워커가 끝났고 출력은 남아 있지 않아요. 결과 탭을 확인해 주세요.' : '아직 출력이 없어요.'}</p>
        {:else}
          <pre class="term" bind:this={outEl}>{output}</pre>
        {/if}
      {:else if tab === 'prompt'}
        {#if prompt == null}
          <div class="skeleton">{#each [88, 70, 94, 60] as w, i (i)}<span style="width:{w}%"></span>{/each}</div>
        {:else}
          <pre class="term prose">{prompt}</pre>
        {/if}
      {:else if task.result}
        {#if task.result.files?.length}<AttachmentList task={taskId} files={task.result.files} />{/if}
        <pre class="term json">{@html highlight(JSON.stringify(task.result, null, 2))}</pre>
      {:else}
        <p class="note">아직 result.json이 없어요.</p>
      {/if}
    </div>
  </aside>
{/if}

<style>
  .panel {
    width: 440px;
    flex: none;
    display: flex;
    flex-direction: column;
    border-left: 1px solid var(--border);
    background: var(--surface);
    min-height: 0;
  }
  /* Window too narrow to share the row: slide over the graph instead of squeezing it. */
  .panel.overlay {
    position: absolute;
    top: 0;
    right: 0;
    bottom: 0;
    z-index: 10;
    width: min(440px, 92vw);
    box-shadow: -18px 0 40px var(--shade);
  }
  .btn.open {
    margin-top: var(--s3);
  }
  .mission {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
    overflow-wrap: anywhere;
  }
  header {
    display: flex;
    justify-content: space-between;
    gap: var(--s3);
    padding: var(--s5) var(--s5) var(--s4);
  }
  h2 {
    font-size: 18px;
    font-weight: 650;
    margin: 2px 0 var(--s2);
    display: flex;
    align-items: baseline;
    gap: var(--s2);
  }
  .slice {
    font-size: 13px;
    font-weight: 500;
    color: var(--muted);
  }
  .meta {
    display: flex;
    flex-wrap: wrap;
    gap: var(--s3);
    font-size: 12px;
    color: var(--faint);
    align-items: center;
  }
  .pill {
    padding: 1px 8px;
    border-radius: 999px;
    background: var(--surface-3);
    color: var(--muted);
    text-transform: capitalize;
  }
  .pill.running {
    color: var(--accent);
    background: var(--accent-tint);
  }
  .pill.done {
    color: var(--success);
    background: var(--success-tint);
  }
  .pill.failed,
  .pill.blocked {
    color: var(--danger);
    background: var(--danger-tint);
  }
  .pill.stalled {
    color: var(--warning);
    background: var(--warning-tint);
  }
  .close {
    width: 30px;
    height: 30px;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: var(--surface-2);
    display: grid;
    place-items: center;
    flex: none;
  }
  .close svg {
    width: 12px;
    height: 12px;
  }
  .close path {
    stroke: var(--muted);
    stroke-width: 1.8;
    stroke-linecap: round;
  }
  .ask {
    margin: 0 var(--s5) var(--s4);
    padding: var(--s4);
    border-radius: var(--radius);
    border: 1px solid var(--warning-line);
    background: var(--warning-wash);
    display: grid;
    gap: var(--s2);
  }
  .inbox {
    margin: 0 var(--s5) var(--s4);
    display: grid;
    gap: var(--s2);
  }
  .inbox.dragging { outline: 2px dashed var(--accent); outline-offset: 4px; }
  .inbox-actions { display: flex; justify-content: flex-end; gap: var(--s2); }
  textarea {
    font: inherit;
    color: var(--text);
    background: var(--bg);
    border: 1px solid var(--border-strong);
    border-radius: var(--radius-sm);
    padding: var(--s2) var(--s3);
    resize: vertical;
  }
  .tabs {
    display: flex;
    gap: var(--s1);
    padding: 0 var(--s5);
    border-bottom: 1px solid var(--border);
  }
  .tabs button {
    position: relative;
    padding: var(--s2) var(--s3);
    border: none;
    background: none;
    color: var(--muted);
    font-weight: 550;
  }
  .tabs button::after {
    content: '';
    position: absolute;
    left: var(--s3);
    right: var(--s3);
    bottom: -1px;
    height: 2px;
    border-radius: 2px;
    background: var(--accent);
    transform: scaleX(0);
    transition: transform 240ms var(--ease);
  }
  .tabs button.on {
    color: var(--text);
  }
  .tabs button.on::after {
    transform: scaleX(1);
  }
  .body {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    padding: var(--s4) var(--s5) var(--s5);
  }
  .term {
    flex: 1;
    margin: 0;
    overflow: auto;
    padding: var(--s3) var(--s4);
    border-radius: var(--radius-sm);
    background: var(--bg);
    border: 1px solid var(--border);
    font-family: var(--mono);
    font-size: 11.5px;
    line-height: 1.55;
    color: var(--term);
    white-space: pre-wrap;
    word-break: break-word;
  }
  .term.prose {
    font-size: 12px;
  }
  .json :global(.k) {
    color: var(--accent);
  }
  .json :global(.s) {
    color: var(--json);
  }
  .json :global(.l) {
    color: var(--warning);
  }
  .json :global(.n) {
    color: var(--info);
  }
  .note {
    color: var(--muted);
  }
  /* Skeleton lines with a moving shimmer (translateX only). */
  .skeleton {
    display: grid;
    gap: var(--s3);
    padding: var(--s3) 0;
  }
  .skeleton span {
    position: relative;
    height: 11px;
    border-radius: 6px;
    background: var(--surface-3);
    overflow: hidden;
  }
  .skeleton span::after {
    content: '';
    position: absolute;
    inset: 0;
    background: linear-gradient(90deg, transparent, var(--shimmer), transparent);
    transform: translateX(-100%);
    animation: shimmer 1.3s ease-in-out infinite;
  }
  @keyframes shimmer {
    to {
      transform: translateX(100%);
    }
  }
</style>
