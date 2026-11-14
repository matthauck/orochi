<script lang="ts" module>
  export interface RevRow {
    key: string;
    /** Leading mono token: turn number or short sha. */
    tag: string;
    title: string;
    stats?: string | null;
    meta?: string | null;
    on: boolean;
  }
</script>

<script lang="ts">
  // A dropdown list of revisions (turns or commits): click picks one, shift-click extends a range.
  let { label, rows, onPick, hint, empty = 'Nothing here yet' }: {
    label: string;
    rows: RevRow[];
    onPick: (i: number, shift: boolean) => void;
    hint?: string;
    empty?: string;
  } = $props();
  let open = $state(false);
  let root: HTMLElement | undefined = $state();
  // Open toward the side with room: near the right edge the list aligns to the button's right.
  let alignRight = $state(false);
  function toggle() {
    if (!open && root) {
      const r = root.getBoundingClientRect();
      alignRight = r.left + Math.min(560, window.innerWidth * 0.9) > window.innerWidth - 8;
    }
    open = !open;
  }

  function onDoc(e: MouseEvent) {
    if (open && root && !root.contains(e.target as Node)) open = false;
  }
  function pick(i: number, e: MouseEvent) {
    onPick(i, e.shiftKey);
    if (!e.shiftKey) open = false;
  }
</script>

<svelte:document onmousedown={onDoc} />

<div class="rm" bind:this={root}>
  <button class="ghost cur" aria-haspopup="listbox" aria-expanded={open} onclick={toggle} title={label}>
    <span class="lbl">{label}</span><span class="car" aria-hidden="true">▾</span>
  </button>
  {#if open}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <div class="pop" class:right={alignRight} role="listbox" tabindex="-1" onkeydown={(e) => { if (e.key === 'Escape') { e.stopPropagation(); open = false; } }}>
      {#if hint}<div class="hint">{hint}</div>{/if}
      {#each rows as r, i (r.key)}
        <button class="row" class:on={r.on} role="option" aria-selected={r.on} onclick={(e) => pick(i, e)}>
          <span class="tag mono">{r.tag}</span>
          <span class="title">{r.title}</span>
          {#if r.stats}<span class="stats mono">{r.stats}</span>{/if}
          {#if r.meta}<span class="meta">{r.meta}</span>{/if}
        </button>
      {:else}
        <div class="hint">{empty}</div>
      {/each}
    </div>
  {/if}
</div>

<style>
  .rm { position: relative; min-width: 0; }
  .cur { display: inline-flex; align-items: center; gap: 6px; max-width: 420px; font-size: var(--fs-sm); border: 1px solid var(--border); padding: 2px 8px; }
  .lbl { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .car { color: var(--fg-faint); font-size: var(--fs-xs); }
  .pop {
    position: absolute; z-index: 30; top: calc(100% + 4px); left: 0; width: min(560px, 90vw); max-height: 60vh; overflow-y: auto;
    background: var(--bg-elev); border: 1px solid var(--border); border-radius: 8px; box-shadow: var(--shadow); padding: 4px;
  }
  .pop.right { left: auto; right: 0; }
  .hint { color: var(--fg-faint); font-size: var(--fs-xs); padding: 4px 8px; }
  .row { display: flex; align-items: baseline; gap: 8px; width: 100%; text-align: left; border: 0; border-radius: 5px; background: transparent; padding: 4px 8px; color: var(--fg); }
  .row:hover { background: var(--bg-sel); }
  .row.on { background: var(--accent-soft); }
  .tag { flex: none; color: var(--fg-faint); font-size: var(--fs-xs); min-width: 24px; }
  .title { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .stats { flex: none; font-size: var(--fs-xs); color: var(--fg-dim); }
  .meta { flex: none; font-size: var(--fs-xs); color: var(--fg-faint); }
  @media (max-width: 800px) {
    .rm { flex: 1 1 0; max-width: 100%; }
    .cur { max-width: 100%; width: 100%; min-height: 44px; }
    .lbl { min-width: 0; flex: 1; text-align: left; }
    .pop, .pop.right { position: fixed; left: 8px; right: 8px; top: auto; bottom: calc(8px + env(safe-area-inset-bottom)); width: auto; max-height: 70dvh; z-index: 60; padding: var(--sp-2); box-shadow: 0 0 0 100vmax var(--scrim), var(--shadow); }
    .row { min-height: 48px; align-items: center; flex-wrap: wrap; }
    .hint { padding: var(--sp-2); }
  }
</style>
