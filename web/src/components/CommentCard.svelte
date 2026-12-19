<script lang="ts">
  import {
    deleteComment, diffSel, editComment, replyToComment, revealComment, sendComments, setCommentStatus, shownStatus, ui,
  } from '../lib/app.svelte';
  import { hasMoved, rangeLabel, type ViewSnapshot } from '../lib/comments';
  import type { Comment } from '../lib/types';
  import { emojiParts } from '../lib/emoji';
  import CommentEditor from './CommentEditor.svelte';
  import ReactionBar from './ReactionBar.svelte';

  let { c, view, showQuote = false, onToggle }: { c: Comment; view: ViewSnapshot; showQuote?: boolean; onToggle?: () => void } = $props();
  /** Clicking the card's header row (not its buttons) folds a resolved thread back to its one-line stub. */
  function onMetaClick(e: MouseEvent) {
    if (!onToggle || (e.target as HTMLElement | null)?.closest('button, a, input')) return;
    onToggle();
  }
  function onCardKey(e: KeyboardEvent) {
    if (onToggle && e.target === e.currentTarget && e.key === 'Enter') {
      e.preventDefault();
      onToggle();
    }
  }
  const editing = $derived(diffSel.editor?.mode === 'edit' && diffSel.editor.commentId === c.id);
  const moved = $derived(hasMoved(c));
  const status = $derived(shownStatus(c));
  /** On a report item the card sits under the item, so it needs no location. */
  const onItem = $derived(!!c.report_item);
  const label = $derived(onItem ? `report item “${c.quote[0] ?? ''}”` : `${c.anchor.path}:${rangeLabel(c.anchor)}${c.anchor.side === 'old' ? ' (old)' : ''}`);
  const here = $derived(
    c.anchor.side === 'new' && view.latest && c.current_start_line !== null
      ? rangeLabel({ start_line: c.current_start_line, end_line: c.current_end_line ?? c.current_start_line })
      : null,
  );
  /** A click on the text opens the reply box (or the editor for an unsent comment); a text
   *  selection made by dragging is left alone. Keyboard users have R / e. */
  function openFromBody() {
    if (window.getSelection()?.toString()) return;
    if (status === 'pending') editComment(c);
    else replyToComment(c);
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
<div
  class="card {status}"
  class:item={onItem}
  class:agent={c.author === 'agent'}
  class:warn={c.lines_changed_since_sent}
  class:gone={c.outdated && !c.lines_changed_since_sent}
  tabindex="0"
  role="group"
  aria-label="Comment on {label}"
  data-comment={c.id}
  onfocus={() => (ui.focus = 'pane')}
  onclick={() => revealComment(c)}
  onkeydown={onCardKey}
>
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="meta" class:fold={!!onToggle} onclick={onMetaClick} title={onToggle ? 'Click to collapse' : undefined}>
    {#if c.author === 'agent'}<span class="who" title="Written by the agent with the comment_reply tool">Claude</span>{/if}
    <span class="pill {status}">{status}</span>
    {#if !onItem}<span class="mono rng">{label}</span>{/if}
    {#if c.reply_to && c.author !== 'agent'}<span class="tag">reply</span>{/if}
    {#if moved && here}<span class="tag" title="Re-anchored by quote search">moved to L{here}</span>{/if}
    {#if c.lines_changed_since_sent}<span class="tag warn" title="The quoted lines differ in the latest snapshot">lines changed</span>{/if}
    {#if c.outdated && !c.lines_changed_since_sent}<span class="tag err" title="The quoted lines no longer exist">lines gone</span>{/if}
    <span class="sp"></span>
    {#if status === 'pending'}
      <button class="ghost" onclick={() => editComment(c)} title="Edit (e)">Edit</button>
      <button class="ghost" onclick={() => deleteComment(c)} title="Delete (dd)">Delete</button>
      <button onclick={() => sendComments(c.task_id, [c.id])} title="Send just this comment as a steer (s)">Send <kbd>s</kbd></button>
    {:else}
      {#if !c.reply_to}
        <button class="ghost" onclick={() => setCommentStatus(c, status === 'resolved' ? 'sent' : 'resolved')} title="Resolve / reopen the whole thread (r)">{status === 'resolved' ? 'Unresolve' : 'Resolve'}</button>
      {/if}
      <button class="ghost" onclick={() => replyToComment(c)} title="Reply as a new comment (R)">Reply</button>
    {/if}
  </div>
  {#if showQuote}<pre class="q">{c.quote.join('\n')}</pre>{/if}
  {#if editing}
    <CommentEditor {label} flush />
  {:else}
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="body" onclick={openFromBody} title={status === 'pending' ? 'Click to edit' : 'Click to reply'}>{#each emojiParts(c.body) as p}{#if 'img' in p}<img class="emoji-img" src={p.img} alt={`:${p.name}:`} title={`:${p.name}:`} />{:else}{p.text}{/if}{/each}</div>
  {/if}
  <ReactionBar {c} />
</div>

<style>
  .card { margin: 4px 8px 6px 56px; padding: 6px 10px; border: 1px solid var(--border); border-left: 3px solid var(--fg-faint); border-radius: 8px; background: var(--bg-elev); font: var(--fs-sm)/1.45 var(--sans); white-space: normal; text-align: left; }
  .card.item { margin: 4px 0 6px; }
  .card.item.agent { margin-left: 20px; }
  .card.agent { margin-left: 76px; background: color-mix(in srgb, var(--accent) 7%, var(--bg-elev)); }
  .who { font-weight: 650; color: var(--accent); }
  .card.pending { border-left-color: var(--warn); }
  .card.sent { border-left-color: var(--accent); }
  .card.resolved { border-left-color: var(--ok); opacity: 0.75; }
  .card.warn { border-color: var(--warn); }
  .card.gone { border-color: var(--err); }
  .card:focus-visible { outline: 2px solid var(--accent); outline-offset: 1px; }
  .meta { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; font-size: var(--fs-xs); }
  .sp { flex: 1; }
  .rng { color: var(--fg-dim); }
  .pill { font-size: var(--fs-xs); text-transform: uppercase; letter-spacing: 0.05em; padding: 0 6px; border-radius: 9px; border: 0; background: var(--ctl); color: var(--fg-dim); }
  .pill.pending { color: var(--warn); border-color: var(--warn); }
  .pill.sent { color: var(--accent); border-color: var(--accent); }
  .pill.resolved { color: var(--ok); border-color: var(--ok); }
  .tag { font-size: var(--fs-xs); padding: 0 6px; border-radius: 4px; background: var(--bg-sunk); color: var(--fg-dim); }
  .tag.warn { background: color-mix(in srgb, var(--warn) 22%, transparent); color: var(--warn); font-weight: 600; }
  .tag.err { background: color-mix(in srgb, var(--err) 20%, transparent); color: var(--err); font-weight: 600; }
  .meta.fold { cursor: pointer; }
  .meta button { padding: 0 7px; font-size: var(--fs-xs); }
  .body { white-space: pre-wrap; margin-top: 3px; overflow-wrap: anywhere; cursor: text; }
  @media (max-width: 800px) {
    .card, .card.agent { margin: 4px 0 6px 8px; max-width: calc(100% - 8px); box-sizing: border-box; }
    .card.agent { margin-left: 16px; max-width: calc(100% - 16px); }
    .meta button { min-height: 44px; min-width: 44px; padding: 0 var(--sp-3); font-size: var(--fs-sm); }
  }
  .q { margin: 4px 0 0; padding: 4px 8px; background: var(--bg-sunk); border-radius: 5px; font: var(--fs-xs)/1.4 var(--mono); overflow-x: auto; }
</style>
