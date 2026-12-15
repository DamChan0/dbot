<script>
  import { open } from '@tauri-apps/plugin-dialog';
  import { store } from './state.svelte.js';

  // `ws` set → edit that session (folder and branch are fixed once created).
  let { ws = null, oncancel = null, oncreated = null } = $props();

  const AGENTS = [
    ['omp', 'omp (기본)'],
    ['claude', 'Claude Code'],
    ['codex', 'Codex'],
  ];
  // Suggestions only: the model is free text and each CLI resolves its own names.
  // omp's list comes from the engine (`omp models --json`); a failed lookup leaves free text.
  const MODELS = { claude: ['opus', 'sonnet', 'haiku'], codex: [] };
  store.loadModels();
  const EFFORTS = [
    ['auto', '자동 (CLI 기본값)'],
    ['low', '낮음'],
    ['medium', '보통'],
    ['high', '높음'],
  ];

  // The form is keyed by session: it starts from `ws` once and then edits its own copy.
  /* svelte-ignore state_referenced_locally */
  let name = $state(ws?.name ?? '');
  /* svelte-ignore state_referenced_locally */
  let cwd = $state(ws?.cwd ?? '');
  let useBranch = $state(false);
  let branch = $state('');
  /* svelte-ignore state_referenced_locally */
  let notes = $state(ws?.notes ?? '');
  /* svelte-ignore state_referenced_locally */
  let files = $state([...(ws?.context_files ?? [])]);
  /* svelte-ignore state_referenced_locally */
  let agent = $state(ws?.lead_agent ?? 'omp');
  /* svelte-ignore state_referenced_locally */
  let model = $state(ws?.model ?? '');
  let suggesting = false; // model suggestion popup presumed open; not rendered, so not $state
  /* svelte-ignore state_referenced_locally */
  let effort = $state(ws?.effort ?? 'auto');
  let busy = $state(false);
  let confirmDelete = $state(false);

  const base = (p) => p.split('/').filter(Boolean).at(-1) ?? p;
  const valid = $derived(name.trim() && (ws || cwd.trim()) && (!useBranch || branch.trim()));

  async function pickFolder() {
    const dir = await open({ directory: true, multiple: false, title: '작업 폴더 선택', defaultPath: cwd || undefined });
    if (typeof dir === 'string') {
      cwd = dir;
      if (!name.trim()) name = base(dir);
    }
  }

  async function pickFiles() {
    const picked = await open({ multiple: true, directory: false, title: 'BOT과 워커가 먼저 읽을 파일', defaultPath: cwd || undefined });
    for (const f of [picked].flat().filter(Boolean)) if (!files.includes(f)) files.push(f);
  }

  async function submit(e) {
    e.preventDefault();
    if (!valid || busy) return;
    busy = true;
    const m = model.trim();
    // On update an empty model clears the saved one; on create it is simply left out.
    const body = { name: name.trim(), notes: notes.trim(), context_files: files, lead_agent: agent, effort, ...(ws || m ? { model: m } : {}) };
    const r = ws
      ? await store.act({ op: 'ws_update', id: ws.id, ...body }, '세션을 저장했어요')
      : await store.act({ op: 'ws_create', cwd: cwd.trim(), ...(useBranch ? { branch: branch.trim() } : {}), ...body }, '세션을 만들었어요');
    busy = false;
    if (!r) return;
    const made = r.workspace;
    if (made) {
      // The WorkspaceChanged event may arrive after the reply: make sure it is listed.
      if (!store.workspace(made.id)) store.workspaces.push(made);
      if (!ws) store.selectWs(made.id);
    }
    oncreated?.(made);
  }

  async function remove() {
    if (await store.act({ op: 'ws_delete', id: ws.id }, '세션을 삭제했어요. 작업 트리 폴더는 그대로 둡니다')) oncreated?.(null);
  }
</script>

<form class="form" onsubmit={submit}>
  <label class="field">
    <span>이름</span>
    <input class="input" bind:value={name} placeholder="예: 결제 모듈 정리" required />
  </label>

  <div class="field">
    <span>작업 폴더</span>
    <div class="row">
      <input class="input mono" bind:value={cwd} placeholder="/home/me/project" readonly={!!ws} aria-label="작업 폴더 경로" />
      {#if !ws}<button type="button" class="btn" onclick={pickFolder}>폴더 선택</button>{/if}
    </div>
  </div>

  {#if !ws}
    <div class="field">
      <label class="check"><input type="checkbox" bind:checked={useBranch} /> 새 브랜치로 작업 트리(worktree) 만들기</label>
      {#if useBranch}
        <input class="input mono" bind:value={branch} placeholder="feature/my-task" aria-label="브랜치 이름" />
        <span class="hint">원본 폴더는 건드리지 않고 별도 폴더에서 작업합니다. git 저장소여야 해요.</span>
      {/if}
    </div>
  {:else if ws.branch}
    <div class="field"><span>브랜치</span><span class="mono">{ws.branch}</span></div>
  {/if}

  <label class="field">
    <span>알아야 할 것</span>
    <textarea class="input" rows="4" bind:value={notes} placeholder="규칙, 주의할 점, 쓰는 도구 등. BOT과 모든 워커가 읽습니다."></textarea>
  </label>

  <div class="field">
    <span>먼저 읽을 파일</span>
    <div class="chips">
      {#each files as f (f)}
        <span class="chip" title={f}>
          {base(f)}
          <button type="button" aria-label="{base(f)} 제거" onclick={() => (files = files.filter((x) => x !== f))}>×</button>
        </span>
      {/each}
      <button type="button" class="btn sm" onclick={pickFiles}>파일 추가</button>
    </div>
  </div>

  <label class="field">
    <span>BOT 에이전트</span>
    <select class="input" bind:value={agent}>
      {#each AGENTS as [v, l] (v)}<option value={v}>{l}</option>{/each}
    </select>
  </label>

  <label class="field">
    <span>모델</span>
    <!-- Escape closes the suggestion popup; it must not also reach the sheet's close-on-Escape.
         The page cannot see whether the popup is open, so treat it as open from typing or a
         click on the field (WebKitGTK opens the list then; arrow keys don't) until one Escape,
         a pick or blur: the next Escape closes the sheet. -->
    <input
      class="input"
      bind:value={model}
      list="session-models"
      placeholder="CLI 기본값"
      maxlength="100"
      autocomplete="off"
      spellcheck="false"
      oninput={(e) => (suggesting = !(e instanceof InputEvent && e.inputType === 'insertReplacementText') && model !== '')}
      onchange={() => (suggesting = false)}
      onblur={() => (suggesting = false)}
      onmousedown={() => (suggesting = true)}
      onkeydown={(e) => {
        if (e.key === 'Escape' && suggesting) {
          suggesting = false;
          e.stopPropagation();
        }
      }}
    />
    <datalist id="session-models">
      {#if agent === 'omp'}
        {#each store.models as m}<option value={m.selector}></option>{/each}
      {:else}
        {#each MODELS[agent] ?? [] as m (m)}<option value={m}></option>{/each}
      {/if}
    </datalist>
    <span class="hint">BOT과, 같은 에이전트를 쓰는 워커의 새 세션부터 적용돼요. 비우면 CLI 기본 모델.</span>
  </label>

  <label class="field">
    <span>Effort</span>
    <select class="input" bind:value={effort}>
      {#each EFFORTS as [v, l] (v)}<option value={v}>{l}</option>{/each}
    </select>
  </label>

  <div class="actions">
    {#if ws}
      {#if confirmDelete}
        <button type="button" class="btn danger" onclick={remove}>정말 삭제</button>
        <button type="button" class="btn" onclick={() => (confirmDelete = false)}>아니요</button>
      {:else}
        <button type="button" class="btn ghost danger" onclick={() => (confirmDelete = true)}>세션 삭제</button>
      {/if}
    {/if}
    <span class="spacer"></span>
    {#if oncancel}<button type="button" class="btn" onclick={oncancel}>닫기</button>{/if}
    <button class="btn primary" disabled={!valid || busy}>{ws ? '저장' : busy ? '만드는 중…' : '세션 만들기'}</button>
  </div>
</form>

<style>
  .form {
    display: grid;
    gap: var(--s4);
  }
  .row {
    display: flex;
    gap: var(--s2);
  }
  .check {
    display: flex;
    gap: var(--s2);
    align-items: center;
    cursor: pointer;
  }
  .hint {
    color: var(--faint);
    font-size: 12px;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: var(--s2);
    align-items: center;
  }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: var(--s1);
    max-width: 220px;
    padding: 2px var(--s1) 2px var(--s3);
    border-radius: 999px;
    background: var(--surface-3);
    font-size: 13px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .chip button {
    width: 22px;
    height: 22px;
    border: 0;
    border-radius: 50%;
    background: none;
    color: var(--muted);
    transition: background-color var(--dur-micro) var(--ease);
  }
  .chip button:hover {
    background: var(--border-strong);
    color: var(--text);
  }
  .actions {
    display: flex;
    gap: var(--s2);
    align-items: center;
  }
  .spacer {
    flex: 1;
  }
</style>
