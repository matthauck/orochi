<script lang="ts">
  import { store } from '../lib/app.svelte';
  import type { TaskUsage } from '../lib/types';
  import { contextLabel, contextLevel, contextTitle, costTitle, formatCost } from '../lib/usage';
  import { limitWindows, limitsFor } from '../lib/limits';
  import type { Vendor } from '../lib/taskSettings';
  import LimitsGauge from './LimitsGauge.svelte';

  let { usage, vendor }: { usage: TaskUsage | undefined; vendor?: Vendor | null } = $props();
  const label = $derived(contextLabel(usage));
  const level = $derived(contextLevel(usage?.context_pct));
  const fill = $derived(Math.max(0, Math.min(100, usage?.context_pct ?? 0)));
  const spent = $derived(usage && usage.cost_usd > 0);
  // On a subscription the plan's limit rings go where the dollars would (the dollars are an
  // API-equivalent figure there, so they move into the hover); without limits data, show dollars.
  const plan = $derived(limitWindows(limitsFor(store.usage, vendor)).length > 0);
</script>

{#if plan || (usage && (label || spent))}
  <div class="usage" role="group" aria-label="Context and usage">
    {#if usage && label}
      <span class="ctx {level}" title={spent && plan ? `${contextTitle(usage)}\n${costTitle(usage)}` : contextTitle(usage)}>
        <span class="k">Context</span> <b>{label}</b>
        {#if usage.context_pct != null}
          <span class="bar" role="meter" aria-label="Context used" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.round(fill)}><i style="width: {fill}%"></i></span>
        {/if}
      </span>
    {/if}
    {#if plan}
      <LimitsGauge taskCost={usage?.cost_usd} {vendor} />
    {:else if usage && spent}
      <span class="cost" title={costTitle(usage)}>{formatCost(usage.cost_usd)}</span>
    {/if}
  </div>
{/if}

<style>
  .usage { display: inline-flex; align-items: center; gap: var(--sp-3); font-size: var(--fs-xs); color: var(--fg-dim); white-space: nowrap; flex: none; }
  .ctx { display: inline-flex; align-items: center; gap: 5px; cursor: default; }
  .ctx b { font-weight: 650; color: var(--fg); font-variant-numeric: tabular-nums; }
  .bar { display: inline-block; width: 44px; height: 4px; border-radius: 2px; background: var(--bg-sunk); box-shadow: inset 0 0 0 1px var(--border); overflow: hidden; }
  .bar i { display: block; height: 100%; background: var(--fg-faint); border-radius: 2px; }
  .ctx.warn b { color: var(--warn); }
  .ctx.warn .bar i { background: var(--warn); }
  .ctx.err b { color: var(--err); }
  .ctx.err .bar i { background: var(--err); }
  .cost { font-variant-numeric: tabular-nums; font-weight: 600; color: var(--fg); cursor: default; }
  .cost::before { content: ''; display: inline-block; width: 3px; height: 3px; border-radius: 50%; background: var(--fg-faint); vertical-align: middle; margin-right: var(--sp-3); }
  @media (max-width: 800px) { .usage { gap: var(--sp-2); } .k { display: none; } }
  .cost:first-child::before { display: none; }
</style>
