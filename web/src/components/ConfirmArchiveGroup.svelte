<script lang="ts">
  import { onMount } from 'svelte';
  import { answerArchiveGroup, ui } from '../lib/app.svelte';

  let btn: HTMLButtonElement | undefined = $state();
  onMount(() => btn?.focus());

  function onKey(e: KeyboardEvent) {
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    const k = e.key.toLowerCase();
    const answer = k === 'a' || e.key === 'Enter' ? true : k === 'o' ? false : e.key === 'Escape' || k === 'n' ? null : undefined;
    if (answer === undefined) return;
    e.preventDefault();
    e.stopPropagation();
    void answerArchiveGroup(answer);
  }
</script>

<svelte:window onkeydowncapture={onKey} />

{#if ui.archiveGroup}
  {@const g = ui.archiveGroup}
  <div class="overlay" role="presentation" onmousedown={(e) => { if (e.target === e.currentTarget) void answerArchiveGroup(null); }}>
    <div class="modal narrow" role="alertdialog" aria-modal="true" aria-labelledby="ag-title" aria-describedby="ag-msg">
      <h3 id="ag-title">Archive "{g.title}"?</h3>
      <p id="ag-msg">{g.count === 1 ? 'One task is' : `${g.count} tasks are`} grouped under it. Archive {g.count === 1 ? 'it' : 'them'} too, or only this one (the rest move to the top of the list)?</p>
      <div class="row">
        <button class="ghost" onclick={() => void answerArchiveGroup(null)}>Cancel <kbd>esc</kbd></button>
        <button onclick={() => void answerArchiveGroup(false)}>Only this one <kbd>o</kbd></button>
        <button class="primary" bind:this={btn} onclick={() => void answerArchiveGroup(true)}>Archive all {g.count + 1} <kbd>a</kbd></button>
      </div>
    </div>
  </div>
{/if}

<style>
  .row { display: flex; justify-content: flex-end; gap: 8px; margin-top: 12px; flex-wrap: wrap; }
</style>
