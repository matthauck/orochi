<script lang="ts">
  import { onMount } from 'svelte';
  import { cancelRemoveReviewRequest, confirmRemoveReviewRequest, ui } from '../lib/app.svelte';
  import { removalCopy } from '../lib/reviewrequest';

  let btn: HTMLButtonElement | undefined = $state();
  onMount(() => btn?.focus());

  const c = $derived(ui.confirmReviewRemoval);
  /** Several of my teams are requested and none is picked yet: choose with the buttons or 1-9. */
  const choosing = $derived(!!c && c.choices.length > 1 && !c.team);
  const copy = $derived(removalCopy(c?.team ?? null));

  function onKey(e: KeyboardEvent) {
    if (e.metaKey || e.ctrlKey || e.altKey || !c) return;
    const stop = () => { e.preventDefault(); e.stopPropagation(); };
    if (e.key === 'Escape' || e.key === 'n' || e.key === 'N') {
      stop();
      cancelRemoveReviewRequest();
    } else if (choosing) {
      const i = /^[1-9]$/.test(e.key) ? Number(e.key) - 1 : -1;
      if (i >= 0 && i < c.choices.length) {
        stop();
        void confirmRemoveReviewRequest(c.choices[i]);
      }
    } else if (e.key === 'y' || e.key === 'Y' || (e.key === 'Enter' && document.activeElement === btn)) {
      stop();
      void confirmRemoveReviewRequest();
    } else if (e.key === 'Enter') {
      e.stopPropagation();
    }
  }
</script>

<svelte:window onkeydowncapture={onKey} />

{#if c}
  <div class="overlay" role="presentation" onmousedown={(e) => { if (e.target === e.currentTarget) cancelRemoveReviewRequest(); }}>
    <div class="modal narrow" role="alertdialog" aria-modal="true" aria-labelledby="rr-title">
      {#if choosing}
        <h3 id="rr-title">Remove which team from review?</h3>
        <p class="dim">The team disappears from your teammates' inboxes too. The PR author can re-request it.</p>
        <div class="col">
          {#each c.choices as t, i (t)}
            <button class="danger" disabled={c.busy} onclick={() => void confirmRemoveReviewRequest(t)}>Remove team/{t} <kbd>{i + 1}</kbd></button>
          {/each}
        </div>
        <div class="row"><button class="ghost" onclick={cancelRemoveReviewRequest}>Cancel <kbd>esc</kbd></button></div>
      {:else}
        <h3 id="rr-title">{copy.title}</h3>
        <p class="dim">{copy.body}</p>
        <div class="row">
          <button class="ghost" onclick={cancelRemoveReviewRequest}>Cancel <kbd>esc</kbd></button>
          <button class="danger" bind:this={btn} disabled={c.busy} onclick={() => void confirmRemoveReviewRequest()}>{copy.button} <kbd>y</kbd></button>
        </div>
      {/if}
    </div>
  </div>
{/if}

<style>
  .row { display: flex; justify-content: flex-end; gap: 8px; margin-top: 12px; }
  .col { display: flex; flex-direction: column; gap: 6px; margin-top: 8px; }
  .dim { color: var(--fg-dim); font-size: var(--fs-sm); margin: 0; }
</style>
