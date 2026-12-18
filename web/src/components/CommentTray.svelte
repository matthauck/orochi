<script lang="ts">
  import { deleteComment, jumpToComment, pendingComments, sendPending, ui } from '../lib/app.svelte';
  import { rangeLabel, sortForSend } from '../lib/comments';
  import type { TaskView } from '../lib/types';

  let { task }: { task: TaskView } = $props();
  const pending = $derived(sortForSend(pendingComments(task.id)));
  let sending = $state(false);

  async function send() {
    if (sending) return;
    sending = true;
    await sendPending();
    sending = false;
  }
  function onNoteKey(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      (e.target as HTMLElement).blur();
      e.stopPropagation();
    } else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      void send();
    }
  }
</script>

{#if pending.length > 0}
  <section class="tray" aria-label="Pending comments">
    <button class="head ghost" onclick={() => (ui.tray.open = !ui.tray.open)} aria-expanded={ui.tray.open}>
      <span>{ui.tray.open ? '▾' : '▸'}</span>
      <strong>Batch (pending comments)</strong>
      <span class="badge">{pending.length}</span>
      <span class="hint">comments added to the batch go out together as one steering message · <kbd>⌃⏎</kbd></span>
    </button>
    {#if ui.tray.open}
      <div class="list">
        {#each pending as c (c.id)}
          <div class="item">
            {#if c.report_item}
              <button class="ghost link item" onclick={() => jumpToComment(c)} title="Open this comment in the Report tab">report: {c.quote[0] ?? 'item'}</button>
            {:else}
              <button class="ghost link mono" onclick={() => jumpToComment(c)} title="Jump to this comment in the diff">{c.anchor.path}:{rangeLabel(c.anchor)}{c.anchor.side === 'old' ? ' (old)' : ''}</button>
            {/if}
            <span class="txt">{c.body}</span>
            <button class="ghost" onclick={() => deleteComment(c)} aria-label="Delete comment" title="Delete">✕</button>
          </div>
        {/each}
      </div>
      <div class="foot">
        <textarea data-tray-note bind:value={ui.tray.note} rows="1" onkeydown={onNoteKey} placeholder="Optional overall note (appended to the message)…"></textarea>
        <button class="primary" disabled={sending} onclick={send}>Send {pending.length} <kbd>⌃⏎</kbd></button>
      </div>
    {/if}
  </section>
{/if}

<style>
  .tray { border-top: 1px solid var(--border-strong); background: var(--bg-elev); max-height: 45%; display: flex; flex-direction: column; min-height: 0; }
  .head { display: flex; align-items: center; gap: 8px; width: 100%; text-align: left; border-radius: 0; padding: 5px 12px; }
  .badge { background: var(--warn-soft); color: var(--warn); border-radius: 9px; padding: 0 7px; font-size: var(--fs-xs); font-weight: 700; }
  .hint { color: var(--fg-faint); font-size: var(--fs-xs); }
  .list { overflow-y: auto; padding: 0 12px; min-height: 0; }
  .item { display: flex; align-items: baseline; gap: 8px; padding: 2px 0; border-top: 1px solid var(--border); }
  .link { color: var(--accent); padding: 0 4px; white-space: nowrap; max-width: 55%; overflow: hidden; text-overflow: ellipsis; direction: rtl; }
  .link.item { direction: ltr; }
  .txt { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--fg-dim); }
  .foot { display: flex; gap: 8px; align-items: flex-end; padding: 6px 12px 8px; }
  .foot textarea { flex: 1; resize: none; }
  @media (max-width: 800px) {
    .hint { display: none; }
    .head { min-height: 44px; padding: 0 var(--sp-3); }
    .item { min-height: 44px; align-items: center; }
    .link { min-height: 44px; }
    .item > button:last-child { min-width: 44px; }
    .foot { flex-direction: column; align-items: stretch; padding-bottom: calc(8px + env(safe-area-inset-bottom)); }
    .foot textarea { min-height: 44px; }
    .tray { max-height: 60%; }
  }
</style>
