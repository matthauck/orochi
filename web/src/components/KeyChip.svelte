<script lang="ts">
  import { openKeyUnlock, store } from '../lib/app.svelte';
  import { keyChip } from '../lib/keyunlock';

  // Shown only when an ssh key the daemon holds is locked or cannot be loaded.
  const chip = $derived(keyChip(store.keys));
</script>

{#if chip}
  <button class="kc ghost {chip.tone}" title={chip.tip} aria-label={chip.tip} onclick={() => openKeyUnlock(chip.key)}>
    <span class="d" aria-hidden="true"></span>
    <span>{chip.text}</span>
  </button>
{/if}

<style>
  .kc { display: inline-flex; align-items: center; gap: 6px; font-size: var(--fs-xs); padding: 0 6px; font-weight: 600; }
  .kc.error { color: var(--err); }
  .kc.warn { color: var(--warn); }
  .d { width: 8px; height: 8px; border-radius: 50%; background: currentColor; }
</style>
