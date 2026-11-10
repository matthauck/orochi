<script lang="ts">
  import { tick } from 'svelte';
  import type { TreeRow } from '../lib/diffmodel';
  import type { DiffFile } from '../lib/types';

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

<nav class="tree" class:focused bind:this={box} aria-label="Changed files">
  {#each rows as r}
    {#if r.kind === 'dir'}
      <div class="dir mono" style="padding-left:{8 + r.depth * 12}px">{r.name}/</div>
    {:else if r.file}
      {@const f = r.file}
      <div class="tf" class:active={active === f.path} class:cursor={focused && cursor === f.path} data-tpath={f.path} style="padding-left:{8 + r.depth * 12}px">
        <input type="checkbox" checked={isViewed(f)} onchange={() => onToggleViewed(f)} aria-label="Viewed {f.path}" tabindex="-1" />
        <button class="ghost name mono" class:done={isViewed(f)} onclick={() => onPick(f.path)} title={f.path}>{r.name}</button>
        {#if note?.(f)}<span class="note">{note(f)}</span>{/if}
        <span class="st st-{f.status}">{f.status[0].toUpperCase()}</span>
      </div>
    {/if}
  {/each}
</nav>

<style>
  .tree { width: 230px; flex-shrink: 0; overflow-y: auto; border-right: 1px solid var(--border); background: var(--bg); padding: 6px 0; }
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
  @media (max-width: 800px) {
    .tree { position: absolute; z-index: 5; right: 0; width: 70%; height: 60%; box-shadow: var(--shadow); }
  }
</style>
