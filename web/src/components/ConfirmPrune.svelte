<script lang="ts">
  import { onMount } from 'svelte';
  import { formatBytes } from '../lib/attachments';
  import { cancelPrune, confirmPruneWorktrees, ui } from '../lib/app.svelte';

  let btn: HTMLButtonElement | undefined = $state();
  onMount(() => btn?.focus());

  function onKey(e: KeyboardEvent) {
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    if (e.key === 'y' || e.key === 'Y') {
      e.preventDefault();
      e.stopPropagation();
      void confirmPruneWorktrees();
    } else if (e.key === 'Escape' || e.key === 'n' || e.key === 'N') {
      e.preventDefault();
      e.stopPropagation();
      cancelPrune();
    } else if (e.key === 'Enter' && document.activeElement !== btn) {
      e.stopPropagation();
    }
  }
  const what = (r: { slots: string[]; trash: number }) =>
    [r.slots.length ? `wt/${r.slots.join(', wt/')}` : '', r.trash ? `${r.trash} left in wt/.trash` : ''].filter(Boolean).join('; ');
</script>

<svelte:window onkeydowncapture={onKey} />

{#if ui.confirmPrune}
  {@const s = ui.confirmPrune.summary}
  <div class="overlay" role="presentation" onmousedown={(e) => { if (e.target === e.currentTarget) cancelPrune(); }}>
    <div class="modal narrow" role="alertdialog" aria-modal="true" aria-labelledby="prune-title">
      <h3 id="prune-title">Free {formatBytes(s.bytes)} by removing unused worktrees?</h3>
      <p class="dim">Only worktrees no task is using, with their build output. Tasks keep their branches; the pool makes new worktrees when one is needed (the first build there starts cold).</p>
      <ul>
        {#each s.repos as r}<li><b>{r.name}</b>: {what(r)} <span class="dim">({formatBytes(r.bytes)})</span></li>{/each}
      </ul>
      <div class="row">
        <button class="ghost" onclick={cancelPrune}>Cancel <kbd>esc</kbd></button>
        <button class="danger" bind:this={btn} disabled={ui.confirmPrune.busy} onclick={() => void confirmPruneWorktrees()}>Remove <kbd>y</kbd></button>
      </div>
    </div>
  </div>
{/if}

<style>
  ul { margin: 8px 0 0; padding-left: 16px; font-size: var(--fs-sm); }
  .row { display: flex; justify-content: flex-end; gap: 8px; margin-top: 12px; }
  .dim { color: var(--fg-dim); font-size: var(--fs-sm); margin: 0; }
</style>
