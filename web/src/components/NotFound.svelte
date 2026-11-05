<script lang="ts">
  import { closePane, loadPr, navigate, ui } from '../lib/app.svelte';
  import { currentRoute } from '../lib/app.svelte';

  const m = $derived(ui.missing);
  function retry() {
    const r = currentRoute();
    if (r.kind === 'pr') {
      ui.missing = null;
      void loadPr(r.ref, true);
    } else navigate(r, { push: false });
  }
</script>

{#if m}
  <div class="nf" role="alert">
    <div class="mark" aria-hidden="true">?</div>
    <h2>Couldn't open this {m.what}</h2>
    <p class="why">{m.message}</p>
    <div class="acts">
      <button class="primary" onclick={closePane}>Back to list <kbd>esc</kbd></button>
      <button onclick={retry}>Try again</button>
    </div>
  </div>
{/if}

<style>
  .nf { height: 100%; display: flex; flex-direction: column; align-items: center; justify-content: center; text-align: center; padding: var(--sp-5); gap: var(--sp-2); }
  .mark { width: 44px; height: 44px; border-radius: 50%; display: grid; place-items: center; font-size: var(--fs-lg); font-weight: 700; color: var(--warn); background: var(--warn-soft); }
  h2 { margin: var(--sp-2) 0 0; font-size: var(--fs-lg); }
  .why { margin: 0; color: var(--fg-dim); max-width: 46ch; }
  .acts { display: flex; gap: var(--sp-2); margin-top: var(--sp-3); }
  .primary kbd { background: transparent; border-color: color-mix(in srgb, currentColor 40%, transparent); color: inherit; margin-left: 4px; }
</style>
