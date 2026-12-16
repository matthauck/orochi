<script lang="ts">
  import { openTask, store } from '../lib/app.svelte';
  import { buildsChip } from '../lib/buildgate';

  // Shown only while builds wait for memory or are paused under memory pressure.
  const chip = $derived(buildsChip(store.builds, (id) => store.tasks[id]?.title));
</script>

{#if chip}
  <button class="bg ghost {chip.tone}" title={chip.tip} aria-label={chip.tip} disabled={!chip.task} onclick={() => chip.task && openTask(chip.task)}>
    <span class="d" aria-hidden="true"></span>
    <span class="hide-sm">{chip.text}</span>
  </button>
{/if}

<style>
  .bg { display: inline-flex; align-items: center; gap: 6px; font-size: var(--fs-xs); padding: 0 6px; font-weight: 600; }
  .bg:disabled { cursor: default; opacity: 1; }
  .bg.error { color: var(--err); }
  .bg.warn { color: var(--warn); }
  .bg .d { animation: pulse 0.8s infinite alternate; }
  .d { width: 8px; height: 8px; border-radius: 50%; background: currentColor; }
  @keyframes pulse { from { opacity: 1; } to { opacity: 0.25; } }
  @media (max-width: 800px) { .hide-sm { display: none; } }
</style>
