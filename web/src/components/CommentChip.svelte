<script lang="ts">
  import { commentsFor, jumpToComment } from '../lib/app.svelte';
  import { commentChipLabel } from '../lib/comments';

  let { taskId, id }: { taskId: string; id: string } = $props();
  const c = $derived(commentsFor(taskId).find((x) => x.id === id));
</script>

{#if c}
  <button class="chip" data-comment-ref={id} onclick={() => jumpToComment(c)} title={c.body} aria-label="Open comment on {commentChipLabel(c)} in the diff">
    <span aria-hidden="true">💬</span> {commentChipLabel(c)}
  </button>
{:else}
  <span class="chip unknown" data-comment-ref={id} title="Comment no longer available"><span aria-hidden="true">💬</span> comment</span>
{/if}

<style>
  .chip { display: inline; padding: 0 6px; margin: 0 1px; border: 1px solid var(--border-strong); border-radius: 9px; background: var(--bg-sunk); color: var(--accent); font: var(--fs-xs)/1.5 var(--mono); cursor: pointer; white-space: nowrap; }
  .chip:hover { border-color: var(--accent); }
  .chip.unknown { color: var(--fg-dim); cursor: default; }
</style>
