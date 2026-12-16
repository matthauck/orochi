<script lang="ts">
  import { installBazelPool, store } from '../lib/app.svelte';
  import { bazelPoolChip } from '../lib/bazelpool';

  // Shown only when a repo uses the shared Bazel pool and its executor is missing, installing or failing.
  const chip = $derived(bazelPoolChip(store.bazelPool));
</script>

{#if chip}
  <button class="bp ghost {chip.tone}" title={chip.tip} aria-label={chip.tip} disabled={!chip.install} onclick={() => void installBazelPool()}>
    <span class="d" aria-hidden="true"></span>
    <span class="hide-sm">{chip.text}</span>
  </button>
{/if}

<style>
  .bp { display: inline-flex; align-items: center; gap: 6px; font-size: var(--fs-xs); padding: 0 6px; font-weight: 600; }
  .bp:disabled { cursor: default; opacity: 1; }
  .bp.error { color: var(--err); }
  .bp.warn { color: var(--warn); }
  .bp.busy { color: var(--muted); }
  .bp.busy .d { animation: pulse 0.8s infinite alternate; }
  .d { width: 8px; height: 8px; border-radius: 50%; background: currentColor; }
  @keyframes pulse { from { opacity: 1; } to { opacity: 0.25; } }
  @media (max-width: 800px) { .hide-sm { display: none; } }
</style>
