<script lang="ts">
  import { store } from '../lib/app.svelte';
  import { drainText } from '../lib/drain';

  let { full = false }: { full?: boolean } = $props();
  const d = $derived(store.drain);
  const text = $derived(d?.draining ? drainText(d) : '');
  const tip = $derived(d?.reason ? `${text}\nReason: ${d.reason}` : text);
</script>

{#if d?.draining}
  <span class="dc" class:full title={tip} role="status">
    <span class="d" aria-hidden="true"></span>
    <span class={full ? '' : 'hide-sm'}>{text}</span>
  </span>
{/if}

<style>
  .dc { display: inline-flex; align-items: center; gap: 6px; font-size: var(--fs-xs); color: var(--warn); padding: 0 6px; font-weight: 600; }
  .d { width: 8px; height: 8px; border-radius: 50%; background: var(--warn); animation: pulse 0.8s infinite alternate; }
  @keyframes pulse { from { opacity: 1; } to { opacity: 0.25; } }
  @media (max-width: 800px) { .hide-sm { display: none; } }
</style>
