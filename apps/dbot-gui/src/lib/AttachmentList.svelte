<script>
  import { convertFileSrc, invoke } from '@tauri-apps/api/core';
  import { store } from './state.svelte.js';

  let { files, workspace = null, task = null } = $props();
  let thumbs = $state([]);

  $effect(() => {
    const args = { workspace, task, files: [...files] };
    thumbs = [];
    let stale = false;
    invoke('attachment_previews', args).then((paths) => {
      if (!stale) thumbs = paths.map((p) => p && convertFileSrc(p));
    }).catch(() => { /* Missing files still have chips that explain the error when opened. */ });
    return () => { stale = true; };
  });

  function label(path) {
    const name = path.split('/').at(-1) || path;
    if (workspace == null) return name;
    return name.replace(/^\d{4,}-/, '').replace(/^\d{16,}-clipboard\.png$/, 'clipboard.png');
  }
  function open(file) {
    invoke('open_attachment', { workspace, task, file }).catch((err) => store.toast(String(err), 'error'));
  }
</script>

<div class="files" aria-label="첨부 파일">
  {#each files as file, i}
    <button class="btn sm attachment" type="button" title={file} onclick={() => open(file)}>
      {#if thumbs[i]}
        <img src={thumbs[i]} alt="" loading="lazy" onerror={() => (thumbs[i] = null)} />
      {/if}
      <span>{label(file)}</span>
    </button>
  {/each}
</div>

<style>
  .files { display: flex; flex-wrap: wrap; gap: var(--s2); padding-block: var(--s2); max-height: 192px; overflow: auto; }
  .attachment { display: flex; flex-direction: column; align-items: start; max-width: min(180px, 100%); height: fit-content; color: var(--text); }
  img { display: block; max-height: 96px; max-width: 100%; object-fit: contain; }
  span { width: 100%; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
</style>
