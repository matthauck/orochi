<script lang="ts">
  import { pollNow, store, ui } from '../lib/app.svelte';
  import { relTime } from '../lib/format';
  import { agoText, rateInfo, syncSummary } from '../lib/forgesync';

  let { full = false }: { full?: boolean } = $props();
  const forges = $derived(store.forge.filter((f) => f.enabled));
  const errors = $derived(forges.reduce((n, f) => n + f.poll_errors.length + (f.last_error ? 1 : 0), 0));
  const polling = $derived(forges.some((f) => f.polling));
  const bad = $derived(forges.some((f) => f.last_poll_ok === false));
  const lowest = $derived(
    forges.map((f) => f.rate_limit).filter((r): r is NonNullable<typeof r> => !!r).sort((a, b) => a.remaining / a.limit - b.remaining / b.limit)[0] ?? null,
  );
  const last = $derived(forges.map((f) => f.last_poll_at).filter((x): x is string => !!x).sort().pop() ?? null);
  const sync = $derived(syncSummary(forges));
  const rate = $derived(rateInfo(forges));
  const tip = $derived(
    forges
      .map((f) => [
        `${f.id} (${f.host})${f.me ? ` as @${f.me}` : ''}: ${f.pr_count} open PRs, ${f.interval_secs === 0 ? 'manual sync (Refresh / g R)' : `every ${f.interval_secs}s`}`,
        f.rate_limit ? `rate limit ${f.rate_limit.remaining}/${f.rate_limit.limit}${f.rate_limit.reset ? `, resets ${new Date(f.rate_limit.reset).toLocaleTimeString()}` : ''}` : '',
        f.last_error ? `last error: ${f.last_error}` : '',
        ...f.poll_errors.map((e) => `${e.pr}: ${e.message}`),
      ].filter(Boolean).join('\n'))
      .join('\n\n') + '\n\nClick to poll now',
  );
</script>

{#if forges.length}
  <button class="fc ghost" class:bad class:warn={!bad && errors > 0} title={tip} onclick={() => void pollNow()} aria-label="Forge status; click to poll now">
    <span class="d" class:spin={polling}></span>
    {#if full}
      <span>{forges.map((f) => f.id).join(', ')}</span>
      <span>{sync.manual ? 'manual sync, ' : ''}{sync.syncedAt ? `synced ${agoText(relTime(sync.syncedAt, ui.now))}` : last ? `last synced ${agoText(relTime(last, ui.now))}` : 'never synced'}</span>
      {#if rate}<span class:low={rate.low} title={rate.reset ? `Rate limit resets ${new Date(rate.reset).toLocaleTimeString()}` : ''}>rate {rate.remaining}/{rate.limit}{rate.low ? ' (low)' : ''}</span>{/if}
      <span>{errors} error{errors === 1 ? '' : 's'}</span>
    {:else}
      <span class="hide-sm">{lowest ? `${lowest.remaining}/${lowest.limit}` : 'forge'}</span>
      {#if errors}<span class="n">{errors}</span>{/if}
    {/if}
  </button>
{/if}

<style>
  .fc { display: inline-flex; align-items: center; gap: 6px; font-size: var(--fs-xs); color: var(--fg-dim); padding: 0 6px; }
  .d { width: 8px; height: 8px; border-radius: 50%; background: var(--ok); }
  .bad .d { background: var(--err); }
  .warn .d { background: var(--warn); }
  .spin { animation: pulse 0.8s infinite alternate; }
  .low { color: var(--warn); font-weight: 600; }
  .n { background: var(--warn); color: var(--bg); border-radius: 8px; padding: 0 5px; font-size: var(--fs-xs); }
  .bad .n { background: var(--err); }
  @keyframes pulse { from { opacity: 1; } to { opacity: 0.25; } }
  @media (max-width: 800px) { .hide-sm { display: none; } }
</style>
