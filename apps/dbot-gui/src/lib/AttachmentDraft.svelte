<script>
  import { invoke } from '@tauri-apps/api/core';
  import { getCurrentWebview } from '@tauri-apps/api/webview';
  import { open } from '@tauri-apps/plugin-dialog';
  import { store } from './state.svelte.js';

  let { files = $bindable(), dragging = $bindable(false), cwd, region } = $props();
  // Clipboard IPC only. Files picked or dropped travel to the daemon by path.
  const MAX_ATTACHMENT = 20 * 1024 * 1024;
  const base = (p) => p.split('/').at(-1) || p;

  function attach(paths) {
    const all = [...new Set([...files, ...paths])];
    if (all.length > 16) store.toast('한 메시지에 파일 16개까지 첨부할 수 있습니다', 'error');
    files = all.slice(0, 16);
  }

  export async function pick() {
    try {
      const picked = await open({ multiple: true, directory: false, title: '첨부할 파일 선택', defaultPath: cwd || undefined });
      if (picked) attach(picked);
    } catch (err) {
      store.toast(String(err), 'error');
    }
  }

  export async function paste(e) {
    if (e.clipboardData?.getData('text/plain')) return;
    e.preventDefault();
    try {
      const pasted = Array.from(e.clipboardData?.files ?? []);
      if (!pasted.length) {
        // WebKitGTK may expose neither the image nor URI list to the page.
        attach(await invoke('paste_attachments'));
        return;
      }
      for (const file of pasted) {
        if (files.length === 16) {
          store.toast('한 메시지에 파일 16개까지 첨부할 수 있습니다', 'error');
          break;
        }
        if (file.size > MAX_ATTACHMENT) {
          store.toast(`${file.name}: 붙여넣기는 20 MiB까지 가능합니다`, 'error');
          continue;
        }
        const name = file.name.replace(/[^A-Za-z0-9._-]/g, '_').slice(-128) || 'file';
        attach([await invoke('save_attachment', await file.arrayBuffer(), { headers: { name } })]);
      }
    } catch (err) {
      store.toast(String(err), 'error');
    }
  }

  $effect(() => {
    if (!region) return;
    const un = getCurrentWebview().onDragDropEvent(({ payload: p }) => {
      const target = p.position && document.elementFromPoint(
        p.position.x / window.devicePixelRatio, p.position.y / window.devicePixelRatio,
      );
      const inside = target && region.contains(target) && !region.closest('[inert]');
      dragging = !!inside && (p.type === 'enter' || p.type === 'over');
      if (inside && p.type === 'drop') attach(p.paths);
    });
    return () => { void un.then((f) => f()); };
  });
</script>

{#if files.length}
  <div class="chips" aria-label="첨부할 파일">
    {#each files as f (f)}
      <span class="chip" title={f}>
        <span class="name">{base(f)}</span>
        <button type="button" aria-label="{base(f)} 제거" onclick={() => (files = files.filter((x) => x !== f))}>×</button>
      </span>
    {/each}
  </div>
{/if}

<style>
  .chips { display: flex; flex-wrap: wrap; gap: var(--s2); max-height: 96px; overflow-y: auto; }
  .chip { display: inline-flex; align-items: center; gap: var(--s1); max-width: 220px; padding: 2px var(--s1) 2px var(--s3); border-radius: 999px; background: var(--surface-3); font-size: 13px; }
  .name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  button { flex: none; width: 22px; height: 22px; border: 0; border-radius: 50%; background: none; color: var(--muted); }
  button:hover { background: var(--border-strong); color: var(--text); }
</style>
