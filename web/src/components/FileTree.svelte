<script lang="ts">
  import { tick } from 'svelte';
  import type { TreeRow } from '../lib/diffmodel';
  import type { DiffFile } from '../lib/types';
  import { fastTip } from '../lib/fastTip';
  import { clampTreeWidth, loadTreeWidth, saveTreeWidth, TREE_DEFAULT } from '../lib/treewidth';

  let {
    rows,
    active,
    cursor = null,
    focused = false,
    isViewed,
    onToggleViewed,
    onPick,
    note,
  }: {
    rows: TreeRow[];
    /** File currently scrolled into view in the diff. */
    active: string | null;
    /** Tree cursor row (shown while the tree has keyboard focus). */
    cursor?: string | null;
    focused?: boolean;
    isViewed: (f: DiffFile) => boolean;
    onToggleViewed: (f: DiffFile) => void;
    onPick: (path: string) => void;
    /** Small trailing text per file (e.g. open review threads). */
    note?: (f: DiffFile) => string;
  } = $props();

  let box: HTMLElement | undefined = $state();
  let wrap: HTMLElement | undefined = $state();

  // ---- resizable width (shared by the Diff and PR Files tabs through localStorage) ----
  let width = $state(loadTreeWidth());
  let dragging = $state(false);
  let startX = 0;
  let startW = 0;
  const containerW = () => (wrap?.closest<HTMLElement>('.main, .layout') ?? wrap?.parentElement)?.clientWidth ?? window.innerWidth;
  function dragStart(e: PointerEvent) {
    if (e.button !== 0) return;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    dragging = true;
    startX = e.clientX;
    startW = wrap?.getBoundingClientRect().width ?? width;
    e.preventDefault(); // no text selection while dragging
    e.stopPropagation();
  }
  function dragMove(e: PointerEvent) {
    if (!dragging) return;
    width = clampTreeWidth(startW + e.clientX - startX, containerW());
  }
  function dragEnd() {
    if (!dragging) return;
    dragging = false;
    saveTreeWidth(width);
  }
  function resetWidth(e: Event) {
    e.preventDefault();
    e.stopPropagation();
    width = TREE_DEFAULT;
    saveTreeWidth(null);
  }
  // Keep the highlighted row (cursor while focused, else the file in view) visible in the tree.
  $effect(() => {
    const path = focused ? cursor : active;
    if (!path || !box) return;
    void tick().then(() => {
      const el = [...(box?.querySelectorAll<HTMLElement>('[data-tpath]') ?? [])].find((e) => e.dataset.tpath === path);
      el?.scrollIntoView({ block: 'nearest' });
    });
  });
</script>

<div class="wrap" bind:this={wrap} style:--tw="{width}px" class:dragging>
<nav class="tree" class:focused bind:this={box} aria-label="Changed files">
  {#each rows as r}
    {#if r.kind === 'dir'}
      <div class="dir mono" style="padding-left:{8 + r.depth * 12}px">{r.name}/</div>
    {:else if r.file}
      {@const f = r.file}
      <div class="tf" class:active={active === f.path} class:cursor={focused && cursor === f.path} data-tpath={f.path} style="padding-left:{8 + r.depth * 12}px">
        <input type="checkbox" checked={isViewed(f)} onchange={() => onToggleViewed(f)} aria-label="Viewed {f.path}" tabindex="-1" />
        <button class="ghost name mono" class:done={isViewed(f)} onclick={() => onPick(f.path)} use:fastTip={f.path}>{r.name}</button>
        {#if note?.(f)}<span class="note">{note(f)}</span>{/if}
        <span class="st st-{f.status}">{f.status[0].toUpperCase()}</span>
      </div>
    {/if}
  {/each}
</nav>
<!-- svelte-ignore a11y_no_noninteractive_element_interactions, a11y_click_events_have_key_events -->
<div class="grip" role="separator" aria-orientation="vertical" aria-label="Resize file tree" title="Drag to resize, double-click to reset"
  onpointerdown={dragStart} onpointermove={dragMove} onpointerup={dragEnd} onpointercancel={dragEnd} ondblclick={resetWidth} onclick={(e) => e.stopPropagation()}></div>
</div>

<style>
  .wrap { position: relative; display: flex; flex: 0 0 auto; width: var(--tw, 230px); min-height: 0; min-width: 0; }
  .tree { flex: 1; min-width: 0; overflow-y: auto; border-right: 1px solid var(--border); background: var(--bg); padding: 6px 0; }
  .tree.focused { box-shadow: inset 0 0 0 1px var(--accent); }
  .dir { color: var(--fg-faint); font-size: var(--fs-xs); padding: 4px 8px 2px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .tf { display: flex; align-items: center; gap: 5px; padding-right: 8px; border-left: 2px solid transparent; }
  .tf.active { background: var(--bg-sel); }
  .tf.cursor { background: var(--bg-hover); border-left-color: var(--accent); box-shadow: inset 0 0 0 1px var(--accent); }
  .tf.active.cursor { background: var(--bg-sel); }
  .tf input { margin: 0; }
  .name { flex: 1; min-width: 0; text-align: left; padding: 1px 3px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; border: 0; }
  .name.done { color: var(--fg-faint); text-decoration: line-through; }
  .note { font-size: var(--fs-xs); color: var(--accent); }
  .st { font: 700 var(--fs-xs) var(--mono); color: var(--fg-faint); }
  .st-added { color: var(--ok); } .st-deleted { color: var(--err); } .st-modified { color: var(--accent); }
  .grip { position: absolute; top: 0; bottom: 0; right: -3px; width: 7px; z-index: 6; cursor: col-resize; touch-action: none; background: transparent; transition: background 0.12s; }
  .grip:hover, .wrap.dragging .grip { background: color-mix(in srgb, var(--accent) 45%, transparent); }
  .wrap.dragging { user-select: none; }
  @media (max-width: 800px) {
    /* A file picker drawer over the diff, full height from the left edge. */
    .wrap { position: absolute; z-index: 5; left: 0; top: 0; bottom: 0; width: min(86%, 360px); box-shadow: var(--shadow); }
    .tree { background: var(--bg-elev); -webkit-overflow-scrolling: touch; padding-bottom: env(safe-area-inset-bottom); }
    .tf { min-height: 44px; }
    .tf input { width: 20px; height: 20px; }
    .name { min-height: 40px; font-size: var(--fs-base); }
    .dir { padding-top: 10px; }
    .grip { display: none; }
  }
</style>
