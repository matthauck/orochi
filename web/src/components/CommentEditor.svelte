<script lang="ts">
  import { cancelEditor, diffSel, saveEditor } from '../lib/app.svelte';
  import EmojiComplete from './EmojiComplete.svelte';

  let { label, flush = false }: { label: string; flush?: boolean } = $props();
  let text = $state(diffSel.editor?.text ?? '');
  let el: HTMLTextAreaElement | undefined = $state();
  let saving = $state(false);

  $effect(() => {
    el?.focus();
    el?.scrollIntoView({ block: 'nearest' });
  });

  /** `batch`: keep the new comment pending (collected in the tray) instead of sending it right away. */
  async function save(batch = false) {
    if (!text.trim() || saving || !diffSel.editor) return;
    saving = true;
    diffSel.editor.text = text;
    await saveEditor({ batch });
    saving = false;
  }
  function onKey(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      cancelEditor();
    } else if (e.key === 'Enter' && !e.isComposing) {
      if (e.ctrlKey || e.metaKey) {
        e.preventDefault();
        e.stopPropagation();
        void save(true); // Ctrl/Cmd+Enter: add to the batch
      } else if (!e.shiftKey && !e.altKey) {
        e.preventDefault();
        e.stopPropagation();
        void save(false); // Enter: send now (Shift+Enter inserts a newline)
      }
    }
  }
  const editing = $derived(diffSel.editor?.mode === 'edit');
</script>

<div class="editor" class:flush data-editor>
  <div class="hd"><span class="mono">{label}</span><span class="dim">{editing ? 'edit pending comment' : diffSel.editor?.mode === 'reply' ? 'reply (new comment)' : 'new comment, sent to the agent right away'}</span></div>
  <div class="field">
    <EmojiComplete {el} bind:value={text} />
    <textarea bind:this={el} bind:value={text} rows="3" onkeydown={onKey} placeholder="Comment for the agent… (:emoji)"></textarea>
  </div>
  <div class="row">
    {#if editing}
      <span class="dim"><kbd>⏎</kbd> save · <kbd>⇧⏎</kbd> newline · <kbd>esc</kbd> cancel</span>
    {:else}
      <span class="dim"><kbd>⏎</kbd> send now · <kbd>⌃⏎</kbd> add to batch · <kbd>⇧⏎</kbd> newline · <kbd>esc</kbd> cancel</span>
    {/if}
    <span class="sp"></span>
    <button class="ghost" onclick={cancelEditor}>Cancel</button>
    {#if editing}
      <button class="primary" disabled={!text.trim() || saving} onclick={() => save()}>Save</button>
    {:else}
      <button class="ghost" disabled={!text.trim() || saving} onclick={() => save(true)} title="Keep as pending; send with the tray (⌃⏎ in the pane)">Add to batch</button>
      <button class="primary" disabled={!text.trim() || saving} onclick={() => save(false)}>Send</button>
    {/if}
  </div>
</div>

<style>
  .editor { margin: 4px 8px 6px 56px; padding: 8px; border: 1px solid var(--accent); border-radius: 8px; background: var(--bg-elev); font: var(--fs-sm)/1.45 var(--sans); white-space: normal; }
  .editor.flush { margin: 6px 0 0; }
  .hd { display: flex; gap: 10px; align-items: baseline; margin-bottom: 4px; font-size: var(--fs-xs); }
  .dim { color: var(--fg-faint); font-size: var(--fs-xs); }
  .field { position: relative; }
  textarea { width: 100%; box-sizing: border-box; resize: vertical; min-height: 56px; }
  .row { display: flex; align-items: center; gap: 6px; margin-top: 6px; flex-wrap: wrap; }
  .sp { flex: 1; }
  @media (max-width: 800px) {
    .editor { margin: 4px 0 6px; }
    .row { gap: var(--sp-2); }
    .row .dim { display: none; }
    .row button { flex: 1; }
    .row .sp { display: none; }
    textarea { min-height: 88px; }
  }
</style>
