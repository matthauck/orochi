<script lang="ts">
  import { onMount } from 'svelte';
  import { answerBranchPrompt, ui } from '../lib/app.svelte';

  let btn: HTMLButtonElement | undefined = $state();
  onMount(() => btn?.focus());

  function onKey(e: KeyboardEvent) {
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    const k = e.key.toLowerCase();
    const answer = k === 'k' || e.key === 'Enter' ? 'keep' : k === 'd' && ui.whoami.scope !== 'mobile' ? 'delete' : e.key === 'Escape' || k === 'n' ? null : undefined;
    if (answer === undefined) return;
    e.preventDefault();
    e.stopPropagation();
    void answerBranchPrompt(answer);
  }
</script>

<svelte:window onkeydowncapture={onKey} />

{#if ui.branchPrompt}
  {@const p = ui.branchPrompt}
  <div class="overlay" role="presentation" onmousedown={(e) => { if (e.target === e.currentTarget) void answerBranchPrompt(null); }}>
    <div class="modal narrow" role="alertdialog" aria-modal="true" aria-labelledby="cb-title" aria-describedby="cb-msg">
      <h3 id="cb-title">Archive "{p.title}": branch not merged</h3>
      <p id="cb-msg" class="reason">{p.message}</p>
      {#if ui.whoami.scope !== 'mobile'}<p class="dim">Deleting removes only the local branch; unarchiving brings it back from the task's latest snapshot while snapshots last.</p>{/if}
      <div class="row">
        <button class="ghost" onclick={() => void answerBranchPrompt(null)}>Cancel <kbd>esc</kbd></button>
        {#if ui.whoami.scope !== 'mobile'}<button class="danger" onclick={() => void answerBranchPrompt('delete')}>Delete branch <kbd>d</kbd></button>{/if}
        <button class="primary" bind:this={btn} onclick={() => void answerBranchPrompt('keep')}>Keep branch <kbd>k</kbd></button>
      </div>
    </div>
  </div>
{/if}

<style>
  .reason { white-space: pre-wrap; word-break: break-word; color: var(--warn); }
  .row { display: flex; justify-content: flex-end; gap: 8px; margin-top: 12px; flex-wrap: wrap; }
  .dim { color: var(--fg-dim); font-size: var(--fs-sm); }
</style>
