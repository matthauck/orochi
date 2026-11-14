<script lang="ts">
  import { store } from '../lib/app.svelte';
  import { limitsTitle, windowView } from '../lib/limits';

  // Re-evaluate every 30s so a window that rolled over reads empty without a new report.
  let nowMs = $state(Date.now());
  $effect(() => {
    const t = setInterval(() => (nowMs = Date.now()), 30_000);
    return () => clearInterval(t);
  });

  const five = $derived(windowView(store.usage?.limits?.five_hour, nowMs));
  const week = $derived(windowView(store.usage?.limits?.seven_day, nowMs));
  const title = $derived(limitsTitle(store.usage, nowMs));

  // Ring geometry: r=7 in a 18x18 box; the arc fills clockwise from 12 o'clock as the window fills.
  const R = 7;
  const C = 2 * Math.PI * R;
  const dash = (pct: number) => `${(C * pct) / 100} ${C}`;
</script>

{#if five || week}
  <span class="lg" role="img" aria-label={title} {title}>
    {#each [{ v: five, key: '5h' }, { v: week, key: '7d' }] as r (r.key)}
      {#if r.v}
        <span class="ring {r.v.level}" class:small={r.key === '7d'}>
          <svg viewBox="0 0 18 18" aria-hidden="true">
            <circle class="track" cx="9" cy="9" r={R} />
            <circle class="arc" cx="9" cy="9" r={R} stroke-dasharray={dash(r.v.pct)} transform="rotate(-90 9 9)" />
          </svg>
          {#if r.key === '5h'}<b>{r.v.pct}%</b>{/if}
        </span>
      {/if}
    {/each}
  </span>
{/if}

<style>
  .lg { display: inline-flex; align-items: center; gap: var(--sp-3); padding: 0 6px; font-size: var(--fs-xs); color: var(--fg-dim); cursor: default; white-space: nowrap; }
  .ring { display: inline-flex; align-items: center; gap: 5px; }
  .ring svg { width: 18px; height: 18px; }
  .ring.small svg { width: 13px; height: 13px; }
  .ring b { font-weight: 650; color: var(--fg); font-variant-numeric: tabular-nums; }
  circle { fill: none; stroke-width: 2.5; }
  .track { stroke: var(--border); }
  .arc { stroke: var(--fg-faint); stroke-linecap: round; }
  .ring.ok .arc { stroke: var(--accent, var(--fg-dim)); }
  .ring.warn .arc { stroke: var(--warn); }
  .ring.warn b { color: var(--warn); }
  .ring.err .arc { stroke: var(--err); }
  .ring.err b { color: var(--err); }
</style>
