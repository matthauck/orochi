<script lang="ts">
  import { store } from '../lib/app.svelte';
  import { limitWindows, limitsDetail, limitsFor, limitsTitle, windowView } from '../lib/limits';
  import type { Vendor } from '../lib/taskSettings';

  /** API-equivalent cost of the task on screen, listed with today's. */
  let { taskCost, vendor }: { taskCost?: number; vendor?: Vendor | null } = $props();

  // Re-evaluate every 30s so a window that rolled over reads empty without a new report.
  let nowMs = $state(Date.now());
  $effect(() => {
    const t = setInterval(() => (nowMs = Date.now()), 30_000);
    return () => clearInterval(t);
  });

  // Inner ring and the % beside it: the shortest window; outer ring: the longest (when there are two or more).
  const wins = $derived(limitWindows(limitsFor(store.usage, vendor)));
  const five = $derived(windowView(wins[0]?.w, nowMs));
  const week = $derived(wins.length > 1 ? windowView(wins[wins.length - 1].w, nowMs) : null);
  const title = $derived(limitsTitle(store.usage, nowMs, taskCost, vendor));
  const detail = $derived(limitsDetail(store.usage, nowMs, taskCost, vendor));

  // Concentric rings in one 24x24 box: the week outside, the current 5-hour session inside. Each arc fills
  // clockwise from 12 o'clock as its window fills.
  const rings = $derived(
    [
      { v: week, r: 10.5 },
      { v: five, r: 6.5 },
    ].map(({ v, r }) => ({ v, r, c: 2 * Math.PI * r })),
  );

  // A click opens the details at once (the native tooltip waits for a hover delay, and touch has none).
  let open = $state(false);
  let root: HTMLElement | undefined = $state();
  // Fixed, placed under the gauge and kept on screen (the gauge sits at the left edge on phones).
  let pos = $state({ top: 0, left: 0 });
  const POP_W = 260;
  function toggle() {
    open = !open;
    if (!open || !root) return;
    nowMs = Date.now();
    const r = root.getBoundingClientRect();
    pos = { top: r.bottom + 6, left: Math.max(8, Math.min(r.right - POP_W, window.innerWidth - POP_W - 8)) };
  }
  // Anything scrolling would leave the fixed panel behind: close it.
  $effect(() => {
    if (!open) return;
    const close = () => (open = false);
    window.addEventListener('scroll', close, true);
    return () => window.removeEventListener('scroll', close, true);
  });
  function onWindowPointer(e: PointerEvent) {
    if (open && root && !root.contains(e.target as Node)) open = false;
  }
  function onKey(e: KeyboardEvent) {
    if (open && e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); open = false; }
  }
</script>

<svelte:window onpointerdown={onWindowPointer} onresize={() => (open = false)} />

{#if five || week}
  <span class="wrap" bind:this={root}>
    <button type="button" class="lg" class:credits={detail.credits} aria-label={title} title={open ? undefined : title} aria-expanded={open} onclick={toggle} onkeydown={onKey}>
      <svg viewBox="0 0 24 24" aria-hidden="true">
        {#each rings as g (g.r)}
          <circle class="track" cx="12" cy="12" r={g.r} />
          {#if g.v}
            <circle class="arc {g.v.level}" cx="12" cy="12" r={g.r} stroke-dasharray="{(g.c * g.v.pct) / 100} {g.c}" transform="rotate(-90 12 12)" />
          {/if}
        {/each}
      </svg>
      {#if five}<b class={five.level}>{five.pct}%</b>{/if}
      <!-- The plan's windows are used up and extra-usage credits are billing extra-usage credits. -->
      {#if detail.credits}<span class="cr">$</span>{/if}
    </button>
    {#if open}
      <div class="pop" role="dialog" aria-label="Plan usage limits" style="top: {pos.top}px; left: {pos.left}px; width: {POP_W}px">
        <div class="ph">Plan usage</div>
        {#each detail.rows as r (r.label)}
          <div class="lrow">
            <div class="rl"><span>{r.label}</span><b class={r.view.level}>{r.view.pct}%</b></div>
            <div class="bar"><i class={r.view.level} style="width: {r.view.pct}%"></i></div>
            <div class="rw">{r.view.reset ? r.when : `${r.when} · ${r.at}`}</div>
          </div>
        {/each}
        {#if detail.credits}
          <div class="crow">
            <b>Using extra-usage credits</b>
            <span>The plan limit is reached, so work now is billed. Turns that run into it are paused until the reset unless you send a message.</span>
          </div>
        {/if}
        {#each detail.notes as n (n)}<div class="note">{n}</div>{/each}
      </div>
    {/if}
  </span>
{/if}

<style>
  .wrap { position: relative; display: inline-flex; }
  .lg { display: inline-flex; align-items: center; gap: 6px; padding: 0 6px; font: inherit; font-size: var(--fs-xs); color: var(--fg-dim); white-space: nowrap; background: none; border: 0; border-radius: var(--r); cursor: pointer; }
  .lg:hover, .lg[aria-expanded='true'] { background: var(--ctl); }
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
  .pop { position: fixed; z-index: 50; padding: var(--sp-3); background: var(--bg-elev); border: 1px solid var(--border); border-radius: var(--r-lg); box-shadow: 0 8px 24px rgb(0 0 0 / 0.18); font-size: var(--fs-sm); color: var(--fg); white-space: normal; text-align: left; }
  .ph { font-weight: 650; margin-bottom: var(--sp-2); }
  /* Not `.row`: global.css makes that a flex row, which laid label, % and reset time side by side. */
  .lrow { margin-bottom: var(--sp-3); }
  .rl { display: flex; justify-content: space-between; align-items: baseline; gap: var(--sp-2); }
  .bar { height: 5px; margin: 4px 0 3px; border-radius: 3px; background: var(--bg-sunk); box-shadow: inset 0 0 0 1px var(--border); overflow: hidden; }
  .bar i { display: block; height: 100%; background: var(--accent); }
  .bar i.warn { background: var(--warn); }
  .bar i.err { background: var(--err); }
  .rw { font-size: var(--fs-xs); color: var(--fg-dim); font-variant-numeric: tabular-nums; }
  /* On credits: a filled pill after the %, the rings in the error colour, and a callout in the panel. */
  .cr { display: inline-grid; place-items: center; min-width: 15px; height: 15px; padding: 0 3px; border-radius: 8px; background: var(--err); color: var(--bg); font-weight: 700; font-size: 10px; line-height: 1; }
  .credits .arc { stroke: var(--err); }
  .credits .track { stroke: var(--err); opacity: 0.25; }
  .crow { margin: 0 0 var(--sp-3); padding: 6px 8px; border-radius: var(--r); background: var(--err-soft); color: var(--err); font-size: var(--fs-xs); display: grid; gap: 2px; }
  .crow b { color: inherit; }
  .crow span { color: var(--fg-dim); }
  .note { font-size: var(--fs-xs); color: var(--fg-dim); margin-top: 2px; }
</style>
