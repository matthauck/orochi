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

  // Concentric rings in one 24x24 box: the week outside, the current 5-hour session inside. Each arc fills
  // clockwise from 12 o'clock as its window fills.
  const rings = $derived(
    [
      { v: week, r: 10.5 },
      { v: five, r: 6.5 },
    ].map(({ v, r }) => ({ v, r, c: 2 * Math.PI * r })),
  );
</script>

{#if five || week}
  <span class="lg" role="img" aria-label={title} {title}>
    <svg viewBox="0 0 24 24" aria-hidden="true">
      {#each rings as g (g.r)}
        <circle class="track" cx="12" cy="12" r={g.r} />
        {#if g.v}
          <circle class="arc {g.v.level}" cx="12" cy="12" r={g.r} stroke-dasharray="{(g.c * g.v.pct) / 100} {g.c}" transform="rotate(-90 12 12)" />
        {/if}
      {/each}
    </svg>
    {#if five}<b class={five.level}>{five.pct}%</b>{/if}
  </span>
{/if}

<style>
  .lg { display: inline-flex; align-items: center; gap: 6px; padding: 0 6px; font-size: var(--fs-xs); color: var(--fg-dim); cursor: default; white-space: nowrap; }
  svg { width: 28px; height: 28px; }
  circle { fill: none; stroke-width: 2.4; }
  .track { stroke: var(--fg-faint); opacity: 0.35; }
  /* Flat ends (round caps read as extra length) and a colour well apart from the track. */
  .arc { stroke: var(--accent, var(--fg)); stroke-linecap: butt; }
  .arc.warn { stroke: var(--warn); }
  .arc.err { stroke: var(--err); }
  b { font-weight: 650; color: var(--fg); font-variant-numeric: tabular-nums; }
  b.warn { color: var(--warn); }
  b.err { color: var(--err); }
</style>
