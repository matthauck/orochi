<script lang="ts">
  import { openCodexLogin, store } from '../lib/app.svelte';
  import { codexChip } from '../lib/codexauth';

  // Shown only while a Codex sign-in waits on the host, or the check failed.
  const chip = $derived(codexChip(store.codexAuth));
</script>

{#if chip}
  <button class="cc ghost {chip.tone}" title={chip.tip} aria-label={chip.tip} onclick={openCodexLogin}>
    <span class="d" aria-hidden="true"></span>
    <span>{chip.text}</span>
  </button>
{/if}

<style>
  .cc { display: inline-flex; align-items: center; gap: 6px; font-size: var(--fs-xs); padding: 0 6px; font-weight: 600; }
  .cc.error { color: var(--err); }
  .cc.warn { color: var(--warn); }
  .d { width: 8px; height: 8px; border-radius: 50%; background: currentColor; }
</style>
