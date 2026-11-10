<script lang="ts">
  import type { NextKey } from '../lib/keymap';

  let { keys, items }: { keys: string; items: NextKey[] } = $props();
  const PER_COL = 12;
  const MAX_COLS = 3;
  const shown = $derived(items.slice(0, PER_COL * MAX_COLS));
  const cols = $derived(Array.from({ length: Math.ceil(shown.length / PER_COL) }, (_, i) => shown.slice(i * PER_COL, (i + 1) * PER_COL)));
  const more = $derived(items.length - shown.length);
</script>

<div class="whichkey" role="status" aria-label={`Keys after ${keys}`}>
  <div class="title"><kbd>{keys}</kbd></div>
  <div class="cols">
    {#each cols as col}
      <div class="col">
        {#each col as it}
          <div class="row"><kbd>{it.key}</kbd><span class="lbl">{it.label}</span></div>
        {/each}
      </div>
    {/each}
  </div>
  {#if more > 0}<div class="dim">… +{more} more</div>{/if}
</div>

<style>
  .whichkey {
    position: fixed; right: 16px; bottom: calc(var(--status-h) + 12px); z-index: 55; pointer-events: none;
    max-width: calc(100vw - 32px); max-height: calc(100vh - var(--status-h) - 72px); overflow: hidden;
    background: var(--bg-elev); border: 1px solid var(--border); border-radius: var(--r-lg);
    box-shadow: var(--shadow); padding: var(--sp-2) var(--sp-3); background: color-mix(in srgb, var(--bg-elev) 94%, transparent); backdrop-filter: blur(6px); font-size: var(--fs-xs);
  }
  .title { color: var(--fg-dim); margin-bottom: var(--sp-1); }
  .cols { display: flex; gap: var(--sp-4); }
  .col { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
  .row { display: flex; gap: var(--sp-2); align-items: baseline; white-space: nowrap; }
  .row kbd { min-width: 3.2ch; text-align: center; flex: none; }
  .lbl { overflow: hidden; text-overflow: ellipsis; max-width: 30ch; }
  .dim { color: var(--fg-faint); margin-top: var(--sp-1); }
  @media (max-width: 800px) {
    .whichkey { bottom: 12px; }
    .cols { gap: var(--sp-3); }
    .lbl { max-width: 18ch; }
  }
</style>
