<script lang="ts">
  import { openForge, store, ui } from '../lib/app.svelte';
  import { relTime } from '../lib/format';
  import { agoText, rateInfo, syncSummary } from '../lib/forgesync';

  let { full = false }: { full?: boolean } = $props();
  const forges = $derived(store.forge.filter((f) => f.enabled));
  const errors = $derived(forges.reduce((n, f) => n + f.poll_errors.length + (f.last_error ? 1 : 0), 0));
  const polling = $derived(forges.some((f) => f.polling));
  const octoConfig = $derived(forges.some((f) => f.octobot?.state === 'disconnected' && f.octobot.last_cause === 'config'));
  const octoLocked = $derived(forges.some((f) => f.octobot?.state === 'locked'));
  const octoLive = $derived(forges.some((f) => f.octobot?.state === 'connected'));
  const octoDown = $derived(!octoConfig && forges.some((f) => f.octobot?.state === 'disconnected'));
  const bad = $derived(forges.some((f) => f.last_poll_ok === false) || octoConfig);
  const lowest = $derived(
    forges.map((f) => f.rate_limit).filter((r): r is NonNullable<typeof r> => !!r).sort((a, b) => a.remaining / a.limit - b.remaining / b.limit)[0] ?? null,
  );
  const last = $derived(forges.map((f) => f.last_poll_at).filter((x): x is string => !!x).sort().pop() ?? null);
  const sync = $derived(syncSummary(forges));
  const rate = $derived(rateInfo(forges));
  const tip = $derived(
    [
      sync.syncedAt ? `Synced ${agoText(relTime(sync.syncedAt, ui.now))}` : sync.neverSynced ? 'Not synced yet' : '',
      rate ? `${rate.remaining.toLocaleString()}/${rate.limit.toLocaleString()} API calls left` : '',
    ].filter(Boolean).join(' · ')
    + (errors ? `\n${errors} sync error${errors === 1 ? '' : 's'}` : '')
    + (octoConfig ? '\noctobot: needs config fix' : octoLocked ? '\noctobot: key locked, needs its passphrase' : octoDown ? '\noctobot: reconnecting' : '')
    + '\nClick for forge status and recent events',
  );
</script>

{#if forges.length}
  <button class="fc ghost" class:bad class:warn={!bad && errors > 0} title={tip} onclick={openForge} aria-label="Forge status and recent events">
    <span class="d" class:spin={polling}></span>
    {#if full}
      <span>{forges.map((f) => f.id).join(', ')}</span>
      <span>{sync.manual ? 'manual sync, ' : ''}{sync.syncedAt ? `synced ${agoText(relTime(sync.syncedAt, ui.now))}` : last ? `last synced ${agoText(relTime(last, ui.now))}` : 'never synced'}</span>
      {#if rate}<span class:low={rate.low} title={rate.reset ? `Rate limit resets ${new Date(rate.reset).toLocaleTimeString()}` : ''}>rate {rate.remaining}/{rate.limit}{rate.low ? ' (low)' : ''}</span>{/if}
      <span>{errors} error{errors === 1 ? '' : 's'}</span>
      {#if octoConfig}<span class="octo-err">octobot: fix config</span>
      {:else if octoLocked}<span class="octo-down">octobot: locked</span>
      {:else if octoDown}<span class="octo-down">octobot: reconnecting</span>
      {:else if octoLive}<span class="octo-live">live</span>{/if}
    {:else}
      <span class="hide-sm">{lowest ? `${lowest.remaining}/${lowest.limit}` : 'forge'}</span>
      {#if errors}<span class="n">{errors}</span>{/if}
      {#if octoConfig}<span class="octo-err">!</span>{:else if octoLocked}<span class="octo-down">locked</span>{:else if octoLive}<span class="octo-live">live</span>{/if}
    {/if}
  </button>
{/if}

<style>
  .fc { display: inline-flex; align-items: center; gap: 6px; font-size: var(--fs-xs); color: var(--fg-dim); padding: 0 6px; }
  .d { width: 8px; height: 8px; border-radius: 50%; background: var(--ok); }
  .bad .d { background: var(--err); }
  .warn .d { background: var(--warn); }
  .spin { animation: pulse 0.8s infinite alternate; }
  .octo-live { color: var(--ok); }
  .octo-down { color: var(--warn); }
  .octo-err { color: var(--err); font-weight: 600; }
  .low { color: var(--warn); font-weight: 600; }
  .n { background: var(--warn); color: var(--bg); border-radius: 8px; padding: 0 5px; font-size: var(--fs-xs); }
  .bad .n { background: var(--err); }
  @keyframes pulse { from { opacity: 1; } to { opacity: 0.25; } }
  @media (max-width: 800px) { .hide-sm { display: none; } }
</style>
