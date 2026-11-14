<script lang="ts">
  import type { TaskUsage } from '../lib/types';
  import { contextLabel, contextLevel, contextTitle, costTitle, formatCost } from '../lib/usage';

  let { usage }: { usage: TaskUsage | undefined } = $props();
  const label = $derived(contextLabel(usage));
  const level = $derived(contextLevel(usage?.context_pct));
  const fill = $derived(Math.max(0, Math.min(100, usage?.context_pct ?? 0)));
  const spent = $derived(usage && usage.cost_usd > 0);
</script>

{#if usage && (label || spent)}
  <div class="usage" role="group" aria-label="Context">
    {#if label}
      <!-- Cost is what the task would cost on the API, not what a subscription pays: hover only. -->
      <span class="ctx {level}" title={spent ? `${contextTitle(usage)}\n${costTitle(usage)}` : contextTitle(usage)}>
        <span class="k">Context</span> <b>{label}</b>
        {#if usage.context_pct != null}
          <span class="bar" role="meter" aria-label="Context used" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.round(fill)}><i style="width: {fill}%"></i></span>
        {/if}
      </span>
    {:else if spent}
      <!-- No context figure yet, so there is nothing to hang the hover on: show the cost quietly. -->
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
  @media (max-width: 800px) { .usage { gap: var(--sp-2); } .k { display: none; } }
</style>
