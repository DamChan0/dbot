<script>
  import { tick } from 'svelte';
  import AttachmentDraft from './AttachmentDraft.svelte';
  import AttachmentList from './AttachmentList.svelte';
  import MissionCard from './MissionCard.svelte';
  import { parse, inline } from './md.js';
  import { store } from './state.svelte.js';

  let { ws, graphOpen, ontoggle, onedit, onfocusmission } = $props();

  const msgs = $derived(store.chats[ws.id] ?? []);
  /** A mission's card sits under its newest status line; older lines stay plain text. */
  const cardAt = $derived.by(() => {
    const last = new Map();
    msgs.forEach((m, i) => m.mission != null && last.set(m.mission, i));
    return last;
  });

  let text = $state('');
  /** Absolute paths: the lead is a CLI agent that reads files itself. */
  let files = $state([]);
  let dragging = $state(false);
  let composer = $state();
  let draft = $state();
  let box = $state();
  let list = $state();
  let stick = true;

  const grow = () => {
    if (!box) return;
    box.style.height = 'auto';
    box.style.height = `${Math.min(box.scrollHeight, 200)}px`;
  };

  async function send() {
    const t = text.trim();
    const fs = files;
    if (!t && !fs.length) return;
    text = '';
    files = [];
    await tick();
    grow();
    if (!(await store.send(t, fs))) {
      // Put the draft back around whatever was written while the request was out.
      text = [t, text].filter(Boolean).join('\n');
      files = [...new Set([...fs, ...files])];
      await tick();
      grow();
    }
    stick = true;
  }

  function key(e) {
    // Enter while composing Korean/Japanese text confirms the syllable, never sends.
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      send();
    }
  }

  // Keep the newest line in view unless the reader scrolled up.
  $effect(() => {
    void msgs.length;
    void ws.busy;
    if (stick) tick().then(() => list && (list.scrollTop = list.scrollHeight));
  });
  const onscroll = () => (stick = list.scrollHeight - list.scrollTop - list.clientHeight < 80);
  /** A mission card grows when its plan or result arrives; keep the bottom in view. */
  function follow(node) {
    const ro = new ResizeObserver(() => stick && list && (list.scrollTop = list.scrollHeight));
    ro.observe(node);
    return { destroy: () => ro.disconnect() };
  }

  const time = (ts) => new Date(ts).toLocaleTimeString('ko-KR', { hour: '2-digit', minute: '2-digit' });
</script>

{#snippet rich(blocks)}
  {#each blocks as b, i (i)}
    {#if b.k === 'p'}
      <p>{@render parts(b.parts)}</p>
    {:else if b.k === 'code'}
      <pre><code>{b.text}</code></pre>
    {:else}
      <svelte:element this={b.k}>
        {#each b.items as it, j (j)}<li>{@render parts(it)}</li>{/each}
      </svelte:element>
    {/if}
  {/each}
{/snippet}

{#snippet parts(ps)}
  {#each ps as p, i (i)}
    {#if p.k === 'code'}<code>{p.s}</code>{:else if p.k === 'b'}<strong>{p.s}</strong>{:else}{p.s}{/if}
  {/each}
{/snippet}

<section class="chat" aria-label="BOT과의 대화">
  <header>
    <div class="who">
      <h1>{ws.name}</h1>
      <span class="mono" title={ws.cwd}>{ws.cwd}{ws.branch ? ` (${ws.branch})` : ''}</span>
    </div>
    <button class="btn sm ghost" onclick={onedit}>세션 설정</button>
    <button class="btn sm" aria-expanded={graphOpen} onclick={ontoggle}>{graphOpen ? '그래프 접기' : '그래프 열기'}</button>
  </header>

  <div class="list" bind:this={list} {onscroll} role="log" aria-live="polite">
    {#if msgs.length === 0}
      <div class="teach">
        <h2>BOT에게 일을 맡겨 보세요</h2>
        <p>무엇을 하고 싶은지 편하게 적으면 BOT이 계획을 세우고, 승인하면 워커들이 일합니다.</p>
      </div>
    {/if}
    {#each msgs as m, i (m.ts + ':' + i)}
      {#if m.role === 'system'}
        <div class="sys">
          {#if m.mission != null && store.mission(m.mission)}
            <button class="link" onclick={() => onfocusmission(m.mission)}>{m.text}</button>
          {:else}
            <span>{m.text}</span>
          {/if}
          <time>{time(m.ts)}</time>
        </div>
        {#if cardAt.get(m.mission) === i && store.mission(m.mission)}
          <div class="cardrow" use:follow><MissionCard m={store.mission(m.mission)} onfocus={() => onfocusmission(m.mission)} /></div>
        {/if}
      {:else}
        <div class="msg {m.role}" class:pending={m.pending}>
          <div class="bubble">
            {@render rich(parse(m.text))}
            {#if m.files?.length}<AttachmentList files={m.files} workspace={ws.id} />{/if}
          </div>
          <time>{time(m.ts)}</time>
        </div>
      {/if}
    {/each}
    {#if ws.busy}
      <div class="msg lead">
        <div class="bubble working" role="status">BOT이 생각하는 중 <span class="steps" aria-hidden="true"><i></i></span></div>
      </div>
    {/if}
  </div>

  <form
    class="composer"
    bind:this={composer}
    class:dragging
    onsubmit={(e) => {
      e.preventDefault();
      send();
    }}
  >
    <AttachmentDraft bind:this={draft} bind:files bind:dragging cwd={ws.cwd} region={composer} />
    <div class="row">
      <textarea
        class="input"
        bind:this={box}
        bind:value={text}
        oninput={grow}
        onkeydown={key}
        onpaste={(e) => draft.paste(e)}
        rows="1"
        placeholder={ws.busy ? 'BOT이 일하는 중이에요. 보내면 순서를 기다립니다' : 'BOT에게 지시하기'}
        title="Enter 보내기, Shift+Enter 줄바꿈"
        aria-label="BOT에게 보낼 메시지"
      ></textarea>
      <div class="side">
        {#if ws.queued > 0}<span class="queued" title="앞선 지시를 처리한 뒤 보냅니다">대기 {ws.queued}</span>{/if}
        <button type="button" class="btn ghost" onclick={() => draft.pick()} title="파일을 끌어다 놓거나 이미지를 붙여넣어도 됩니다">파일 첨부</button>
        {#if ws.busy}
          <button type="button" class="btn danger" onclick={() => store.act({ op: 'chat_stop', workspace: ws.id }, 'BOT을 멈췄어요')}>멈추기</button>
        {/if}
        <button class="btn primary" type="submit" disabled={!text.trim() && !files.length}>보내기</button>
      </div>
    </div>
  </form>
</section>

<style>
  .chat {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  header {
    display: flex;
    align-items: center;
    gap: var(--s2);
    padding: var(--s4) var(--s5);
    border-bottom: 1px solid var(--border);
  }
  .who {
    flex: 1;
    min-width: 0;
    display: grid;
  }
  h1 {
    font-size: 17px;
    font-weight: 700;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .who .mono {
    color: var(--faint);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .list {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: var(--s3);
    padding: var(--s5);
  }
  .teach {
    margin: auto;
    max-width: 460px;
    display: grid;
    gap: var(--s3);
    text-align: center;
    color: var(--muted);
  }
  .teach h2 {
    font-size: 20px;
    color: var(--text);
  }
  .msg {
    display: grid;
    gap: 2px;
    max-width: min(640px, 86%);
    animation: enter var(--dur-short) var(--spring) both;
  }
  .msg.user {
    align-self: flex-end;
    justify-items: end;
  }
  .msg.lead {
    align-self: flex-start;
  }
  .bubble {
    padding: var(--s2) var(--s4);
    border-radius: var(--radius);
    background: var(--surface-2);
    overflow-wrap: anywhere;
  }
  .user .bubble {
    background: var(--accent);
    color: var(--on-accent);
  }
  .pending {
    opacity: 0.6;
  }
  .bubble :global(p) {
    margin: 0;
    white-space: pre-wrap;
  }
  .bubble :global(p + p),
  .bubble :global(p + pre),
  .bubble :global(pre + p),
  .bubble :global(ul),
  .bubble :global(ol) {
    margin-top: var(--s2);
  }
  .bubble :global(ul),
  .bubble :global(ol) {
    margin-bottom: 0;
    padding-left: var(--s5);
  }
  .bubble :global(pre) {
    margin: 0;
    padding: var(--s2) var(--s3);
    border-radius: var(--radius-sm);
    background: var(--bg);
    color: var(--text);
    overflow-x: auto;
  }
  .bubble :global(code) {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .bubble :global(:not(pre) > code) {
    padding: 0 var(--s1);
    border-radius: 4px;
    background: var(--bg);
    color: var(--text);
  }
  .working {
    color: var(--muted);
  }
  /* Three-frame stepped dot: cheap to repaint, paused with the window. */
  .steps {
    position: relative;
    display: inline-block;
    width: 21px;
    height: 5px;
    vertical-align: middle;
    background: radial-gradient(circle at 2.5px 2.5px, var(--faint) 2.5px, transparent 3px) 0 0 / 8px 5px repeat-x;
  }
  .steps i {
    position: absolute;
    left: 0;
    top: 0;
    width: 5px;
    height: 5px;
    border-radius: 50%;
    background: var(--accent);
    animation: scan 1.2s steps(3) infinite;
  }
  @keyframes scan {
    to {
      transform: translateX(24px);
    }
  }
  time {
    flex: none;
    white-space: nowrap;
    font-size: 11px;
    color: var(--faint);
  }
  .sys {
    display: flex;
    align-items: baseline;
    gap: var(--s3);
    color: var(--muted);
    font-size: 13px;
    padding: 0 var(--s2);
  }
  .link {
    padding: 0;
    border: 0;
    background: none;
    color: var(--muted);
    text-align: left;
    text-decoration: underline;
    text-decoration-color: var(--border-strong);
    text-underline-offset: 3px;
    transition: color var(--dur-micro) var(--ease);
  }
  .link:hover {
    color: var(--text);
  }
  .cardrow {
    max-width: 640px;
    animation: enter var(--dur-short) var(--spring) both;
  }
  @keyframes enter {
    from {
      opacity: 0;
      transform: translateY(8px);
    }
  }
  .composer {
    display: grid;
    gap: var(--s2);
    padding: var(--s4) var(--s5) var(--s5);
    border-top: 1px solid var(--border);
  }
  .composer.dragging {
    outline: 2px dashed var(--accent);
    outline-offset: -4px;
  }
  /* The buttons drop below the input when the column is too narrow for both. */
  .row {
    display: flex;
    flex-wrap: wrap;
    gap: var(--s3);
    align-items: flex-end;
  }
  .composer textarea {
    flex: 1 1 240px;
    min-width: 0;
    resize: none;
    max-height: 200px;
  }
  .side {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: var(--s2);
    align-items: center;
    margin-left: auto;
  }
  .queued {
    padding: 2px var(--s2);
    border-radius: 999px;
    background: var(--warning-tint);
    color: var(--warning);
    font-size: 12px;
  }
</style>
