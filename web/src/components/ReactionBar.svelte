<script lang="ts">
  // The user's emoji reactions on a comment: one chip per reaction (click removes it) and a picker of
  // quick reactions. Reactions stay in orochi; the agent never sees them.
  import { toggleCommentReaction } from '../lib/app.svelte';
  import { emojiParts } from '../lib/emoji';
  import { QUICK_REACTIONS } from '../lib/comments';
  import type { Comment } from '../lib/types';

  let { c }: { c: Comment } = $props();
  let open = $state(false);
  let wrap = $state<HTMLElement | null>(null);
  const rs = $derived(c.reactions ?? []);

  function pick(e: string) {
    open = false;
    void toggleCommentReaction(c, e);
  }
  function onKey(ev: KeyboardEvent) {
    if (ev.key === 'Escape' && open) {
      ev.preventDefault();
      ev.stopPropagation();
      open = false;
      wrap?.querySelector<HTMLElement>('.add')?.focus();
    }
  }
  function onFocusOut(ev: FocusEvent) {
    if (!wrap?.contains(ev.relatedTarget as Node | null)) open = false;
  }
</script>

{#snippet glyph(e: string)}{#each emojiParts(e) as p}{#if 'img' in p}<img class="emoji-img" src={p.img} alt={`:${p.name}:`} />{:else}{p.text}{/if}{/each}{/snippet}

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="reacts" bind:this={wrap} onkeydown={onKey} onfocusout={onFocusOut} onclick={(e) => e.stopPropagation()}>
  {#each rs as r (r)}
    <button class="r on" onclick={() => pick(r)} title="Remove your {r} reaction" aria-label="Remove reaction {r}">{@render glyph(r)}</button>
  {/each}
  <button class="r add" class:bare={!rs.length} aria-expanded={open} aria-haspopup="true" onclick={() => (open = !open)} title="Add a reaction" aria-label="Add a reaction">
    <svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="6" /><path d="M5.8 9.6a2.6 2.6 0 0 0 4.4 0M6 6.4h.01M10 6.4h.01" /></svg>
  </button>
  {#if open}
    <div class="pick" role="group" aria-label="Reactions">
      {#each QUICK_REACTIONS as e (e)}
        <button class="r" class:on={rs.includes(e)} aria-pressed={rs.includes(e)} onclick={() => pick(e)} title={e}>{e}</button>
      {/each}
    </div>
  {/if}
</div>

<style>
  .reacts { position: relative; display: flex; flex-wrap: wrap; align-items: center; gap: 4px; margin-top: 4px; }
  .r { display: inline-flex; align-items: center; justify-content: center; min-width: 28px; height: 22px; padding: 0 6px; border: 1px solid var(--border); border-radius: var(--r-pill, 11px); background: var(--bg-sunk); font-size: 13px; line-height: 1; cursor: pointer; }
  .r.on { border-color: color-mix(in srgb, var(--accent) 50%, var(--border)); background: var(--accent-soft, color-mix(in srgb, var(--accent) 12%, transparent)); }
  .r:hover { border-color: var(--accent); }
  .add { color: var(--fg-faint); background: transparent; }
  .add.bare { opacity: 0; }
  :global(.card:hover) .add.bare, :global(.card:focus-within) .add.bare, .add.bare[aria-expanded='true'] { opacity: 1; }
  .add svg { width: 14px; height: 14px; fill: none; stroke: currentColor; stroke-width: 1.4; stroke-linecap: round; }
  .pick { position: absolute; left: 0; bottom: calc(100% + 4px); z-index: 30; display: flex; gap: 2px; padding: 4px; border: 1px solid var(--border); border-radius: var(--r-lg, 10px); background: var(--bg-elev); box-shadow: 0 8px 24px -10px var(--shadow, rgba(0, 0, 0, 0.3)); }
  .pick .r { border-color: transparent; background: transparent; font-size: 16px; height: 28px; }
  .pick .r.on, .pick .r:hover { background: var(--ctl); }
  .r :global(.emoji-img) { width: 16px; height: 16px; }
  @media (max-width: 800px) { .add.bare { opacity: 1; } .r { min-height: 32px; min-width: 36px; } }
  @media (hover: none) { .add.bare { opacity: 1; } }
</style>
