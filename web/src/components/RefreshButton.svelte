<script lang="ts">
  import { pollNow, store, ui } from '../lib/app.svelte';
  import { agoText, syncSummary } from '../lib/forgesync';
  import { relTime } from '../lib/format';

  let { compact = false }: { compact?: boolean } = $props();
  const s = $derived(syncSummary(store.forge));
  let busy = $state(false);
  const working = $derived(s.polling || busy);
  const label = $derived(s.syncedAt ? `Synced ${agoText(relTime(s.syncedAt, ui.now))}` : s.neverSynced ? 'Never synced' : '');
  async function go() {
    if (working) return;
    busy = true;
    try { await pollNow(); } finally { busy = false; }
  }
</script>

{#if s.any}
  <span class="rb">
    <button class="r" onclick={go} disabled={working} aria-busy={working} title="Refresh PRs from the forge now (g R)">
      <span class="ic" class:spin={working} aria-hidden="true">↻</span>{#if !compact}<span>{working ? 'Syncing…' : 'Refresh'}</span>{/if}
    </button>
    <span class="when" aria-live="polite">{label}</span>
  </span>
{/if}

<style>
  .rb { display: inline-flex; align-items: center; gap: 8px; }
  .r { display: inline-flex; align-items: center; gap: 5px; white-space: nowrap; }
  .ic { display: inline-block; line-height: 1; }
  .spin { animation: rot 0.9s linear infinite; }
  .when { font-size: var(--fs-xs); color: var(--fg-faint); white-space: nowrap; }
  @keyframes rot { to { transform: rotate(360deg); } }
</style>
