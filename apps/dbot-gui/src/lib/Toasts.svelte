<script>
  import { fly } from 'svelte/transition';
  import { flip } from 'svelte/animate';
  import { store, reducedMotion } from './state.svelte.js';
</script>

<div class="toasts" aria-live="polite">
  {#each store.toasts as t (t.id)}
    <div
      class="toast {t.kind}"
      in:fly={{ y: 16, duration: reducedMotion.current ? 0 : 280 }}
      out:fly={{ x: 24, duration: reducedMotion.current ? 0 : 220 }}
      animate:flip={{ duration: reducedMotion.current ? 0 : 220 }}
    >
      <i></i>{t.text}
    </div>
  {/each}
</div>

{#if !store.connected}
  <div class="snackbar" in:fly={{ y: 24, duration: reducedMotion.current ? 0 : 300 }} role="status">
    <span class="bar"><span></span></span>
    Waiting for dbotd… start it with <code>dbot daemon</code>
  </div>
{/if}

<style>
  .toasts {
    position: fixed;
    right: var(--s5);
    bottom: var(--s5);
    display: flex;
    flex-direction: column;
    gap: var(--s2);
    z-index: 20;
    pointer-events: none;
  }
  .toast {
    display: flex;
    align-items: center;
    gap: var(--s3);
    min-width: 240px;
    max-width: 380px;
    padding: var(--s3) var(--s4);
    border-radius: var(--radius-sm);
    background: var(--surface-3);
    border: 1px solid var(--border-strong);
    box-shadow: 0 10px 30px rgba(0, 0, 0, 0.35);
    font-size: 13px;
  }
  .toast i {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--info);
    flex: none;
  }
  .toast.success i {
    background: var(--success);
  }
  .toast.warning i {
    background: var(--warning);
  }
  .toast.error i {
    background: var(--danger);
  }
  .snackbar {
    position: fixed;
    left: 50%;
    bottom: var(--s5);
    translate: -50% 0;
    padding: var(--s3) var(--s5) var(--s3);
    border-radius: var(--radius-sm);
    background: var(--surface-3);
    border: 1px solid var(--border-strong);
    color: var(--muted);
    overflow: hidden;
    z-index: 21;
  }
  .snackbar code {
    font-family: var(--mono);
    color: var(--text);
  }
  /* Indeterminate progress along the top edge. */
  .bar {
    position: absolute;
    left: 0;
    right: 0;
    top: 0;
    height: 2px;
    overflow: hidden;
  }
  .bar span {
    position: absolute;
    inset: 0;
    width: 40%;
    background: linear-gradient(90deg, transparent, var(--accent), transparent);
    animation: indet 1.4s var(--ease) infinite;
  }
  @keyframes indet {
    from {
      transform: translateX(-100%);
    }
    to {
      transform: translateX(260%);
    }
  }
</style>
