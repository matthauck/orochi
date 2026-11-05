<script lang="ts">
  import { cancelEditor, diffSel, saveEditor } from '../lib/app.svelte';

  let { label, flush = false }: { label: string; flush?: boolean } = $props();
  let text = $state(diffSel.editor?.text ?? '');
  let el: HTMLTextAreaElement | undefined = $state();
  let saving = $state(false);

  $effect(() => {
    el?.focus();
    el?.scrollIntoView({ block: 'nearest' });
  });

  async function save() {
    if (!text.trim() || saving || !diffSel.editor) return;
    saving = true;
    diffSel.editor.text = text;
    await saveEditor();
    saving = false;
  }
  function onKey(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      cancelEditor();
    } else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey) && !e.isComposing) {
      e.preventDefault();
      e.stopPropagation();
      void save();
    }
  }
  const editing = $derived(diffSel.editor?.mode === 'edit');
</script>

<div class="editor" class:flush data-editor>
  <div class="hd"><span class="mono">{label}</span><span class="dim">{editing ? 'edit pending comment' : diffSel.editor?.mode === 'reply' ? 'reply (new comment)' : 'new comment, saved as pending'}</span></div>
  <textarea bind:this={el} bind:value={text} rows="3" onkeydown={onKey} placeholder="Comment for the agent…"></textarea>
  <div class="row">
    <span class="dim"><kbd>⌃⏎</kbd> {editing ? 'save' : 'save as pending'} · <kbd>esc</kbd> cancel</span>
    <span class="sp"></span>
    <button class="ghost" onclick={cancelEditor}>Cancel</button>
    <button class="primary" disabled={!text.trim() || saving} onclick={save}>{editing ? 'Save' : 'Add comment'}</button>
  </div>
</div>

<style>
  .editor { margin: 4px 8px 6px 56px; padding: 8px; border: 1px solid var(--accent); border-radius: 8px; background: var(--bg-elev); font: var(--fs-sm)/1.45 var(--sans); white-space: normal; }
  .editor.flush { margin: 6px 0 0; }
  .hd { display: flex; gap: 10px; align-items: baseline; margin-bottom: 4px; font-size: var(--fs-xs); }
  .dim { color: var(--fg-faint); font-size: var(--fs-xs); }
  textarea { width: 100%; resize: vertical; min-height: 56px; }
  .row { display: flex; align-items: center; gap: 6px; margin-top: 6px; }
  .sp { flex: 1; }
</style>
