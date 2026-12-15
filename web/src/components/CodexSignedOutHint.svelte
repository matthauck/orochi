<script lang="ts">
  import { openCodexLogin, store, ui } from '../lib/app.svelte';
  import { modelVendor } from '../lib/capabilities';
  import { codexSignedOut } from '../lib/codexauth';

  /** The model being picked or typed; the hint shows for an OpenAI model while the host's Codex is signed out. */
  let { model }: { model: string | null | undefined } = $props();
  const show = $derived(!!model?.trim() && modelVendor(ui.options, model) === 'open_ai' && codexSignedOut(store.codexAuth));
</script>

{#if show}
  <p class="hint warn" role="status">Codex isn't signed in. <button type="button" class="link" onclick={openCodexLogin}>Sign in</button></p>
{/if}

<style>
  .hint { margin: var(--sp-2) 0; font-size: var(--fs-sm); color: var(--warn, var(--fg)); }
  .link { background: none; border: none; padding: 0; color: var(--accent, inherit); text-decoration: underline; cursor: pointer; font: inherit; }
</style>
