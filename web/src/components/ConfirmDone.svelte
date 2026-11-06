<script lang="ts">
  import { onMount } from 'svelte';
  import { cancelConfirm, confirmForceArchive, ui } from '../lib/app.svelte';

  let btn: HTMLButtonElement | undefined = $state();
  onMount(() => btn?.focus());

  function onKey(e: KeyboardEvent) {
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    if (e.key === 'y' || e.key === 'Y' || e.key === 'Enter') {
      e.preventDefault();
      e.stopPropagation();
      void confirmForceArchive();
    } else if (e.key === 'Escape' || e.key === 'n' || e.key === 'N') {
      e.preventDefault();
      e.stopPropagation();
      cancelConfirm();
    }
  }
</script>

<svelte:window onkeydowncapture={onKey} />

{#if ui.confirm}
  <div class="overlay" role="presentation" onmousedown={(e) => { if (e.target === e.currentTarget) cancelConfirm(); }}>
    <div class="modal narrow" role="alertdialog" aria-modal="true" aria-labelledby="cd-title" aria-describedby="cd-msg">
      <h3 id="cd-title">Archive "{ui.confirm.title}" anyway?</h3>
      <p id="cd-msg" class="reason">{ui.confirm.message}</p>
      <p class="dim">Forcing discards uncommitted changes, frees the slot and archives the task.</p>
      <div class="row">
        <button class="ghost" onclick={cancelConfirm}>Cancel <kbd>esc</kbd></button>
        <button class="danger" bind:this={btn} onclick={() => void confirmForceArchive()}>Force archive <kbd>y</kbd></button>
      </div>
    </div>
  </div>
{/if}

<style>
  .reason { white-space: pre-wrap; word-break: break-word; color: var(--warn); }
  .row { display: flex; justify-content: flex-end; gap: 8px; margin-top: 12px; }
  .dim { color: var(--fg-dim); font-size: var(--fs-sm); }
</style>
