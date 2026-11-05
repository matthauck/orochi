<script lang="ts">
  import { onMount } from 'svelte';
  import { deleteSummaryLines } from '../lib/archive';
  import { cancelDelete, confirmDeleteTask, ui } from '../lib/app.svelte';

  let btn: HTMLButtonElement | undefined = $state();
  onMount(() => btn?.focus());

  const lines = $derived(ui.confirmDelete ? deleteSummaryLines(ui.confirmDelete.summary) : { remove: [], keep: [] });

  function onKey(e: KeyboardEvent) {
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    if (e.key === 'y' || e.key === 'Y') {
      e.preventDefault();
      e.stopPropagation();
      void confirmDeleteTask();
    } else if (e.key === 'Escape' || e.key === 'n' || e.key === 'N') {
      e.preventDefault();
      e.stopPropagation();
      cancelDelete();
    } else if (e.key === 'Enter' && document.activeElement !== btn) {
      // Enter only confirms when the Delete button itself has focus (it does by default).
      e.stopPropagation();
    }
  }
</script>

<svelte:window onkeydowncapture={onKey} />

{#if ui.confirmDelete}
  <div class="overlay" role="presentation" onmousedown={(e) => { if (e.target === e.currentTarget) cancelDelete(); }}>
    <div class="modal narrow" role="alertdialog" aria-modal="true" aria-labelledby="del-title">
      <h3 id="del-title">Delete "{ui.confirmDelete.summary.title}" permanently?</h3>
      <p class="dim">This cannot be undone. Nothing is touched on the remote.</p>
      <div class="cols">
        <div>
          <h4>Will be removed</h4>
          <ul>{#each lines.remove as l}<li>{l}</li>{/each}</ul>
        </div>
        <div>
          <h4>Stays</h4>
          <ul>{#each lines.keep as l}<li class:warn={l.startsWith('Kept branch')}>{l}</li>{/each}</ul>
        </div>
      </div>
      <div class="row">
        <button class="ghost" onclick={cancelDelete}>Cancel <kbd>esc</kbd></button>
        <button class="danger" bind:this={btn} disabled={ui.confirmDelete.busy} onclick={() => void confirmDeleteTask()}>Delete <kbd>y</kbd></button>
      </div>
    </div>
  </div>
{/if}

<style>
  .cols { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; margin-top: 8px; }
  h4 { margin: 0 0 4px; font-size: var(--fs-sm); color: var(--fg-dim); font-weight: 600; }
  ul { margin: 0; padding-left: 16px; font-size: var(--fs-sm); }
  li.warn { color: var(--warn); }
  .row { display: flex; justify-content: flex-end; gap: 8px; margin-top: 12px; }
  .dim { color: var(--fg-dim); font-size: var(--fs-sm); margin: 0; }
  @media (max-width: 520px) { .cols { grid-template-columns: 1fr; } }
</style>
