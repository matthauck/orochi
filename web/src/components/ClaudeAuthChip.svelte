<script lang="ts">
  import { openClaudeLogin, store } from '../lib/app.svelte';
  import { claudeChip } from '../lib/claudeauth';

  // Shown only when the host's Claude login needs attention (signed out, check failed, sign-in waiting).
  const chip = $derived(claudeChip(store.claudeAuth));
</script>

{#if chip}
  <button class="cc ghost {chip.tone}" title={chip.tip} aria-label={chip.tip} onclick={openClaudeLogin}>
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
