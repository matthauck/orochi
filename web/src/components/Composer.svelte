<script lang="ts">
  import { interrupt, sendMessage, ui } from '../lib/app.svelte';
  import type { TaskView } from '../lib/types';

  let { task }: { task: TaskView } = $props();
  let text = $state('');
  let el: HTMLTextAreaElement | undefined = $state();
  let sending = $state(false);
  const running = $derived(task.agent_state === 'running');

  let seenTick = ui.composerTick;
  $effect(() => {
    if (ui.composerTick !== seenTick) {
      seenTick = ui.composerTick;
      el?.focus();
    }
  });

  async function send() {
    if (!text.trim() || sending) return;
    sending = true;
    const ok = await sendMessage(task.id, text);
    sending = false;
    if (ok) {
      text = '';
      autosize();
    }
  }
  function autosize() {
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = Math.min(el.scrollHeight, 200) + 'px';
  }
  function onKey(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      el?.blur();
      e.stopPropagation();
    } else if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      void send();
    }
  }
</script>

{#if task.done_at}
  <div class="composer doneState" role="status">This task is done. Messages, approvals and interrupts are disabled; the diff shows its final snapshots.</div>
{:else}
<div class="composer">
  <textarea
    bind:this={el}
    bind:value={text}
    rows="1"
    oninput={autosize}
    onkeydown={onKey}
    placeholder={running ? 'Steer the agent (queued until it can read it)…  esc to leave' : 'Message the agent…  (i to focus, esc to leave)'}
  ></textarea>
  <div class="btns">
    {#if running}<button class="danger" onclick={() => interrupt(task.id)} title="ctrl-c">Interrupt</button>{/if}
    <button class="primary" disabled={!text.trim() || sending} onclick={send}>{running ? 'Steer' : 'Send'} <kbd>⏎</kbd></button>
  </div>
</div>
{/if}

<style>
  .composer { display: flex; gap: var(--sp-2); align-items: flex-end; padding: var(--sp-3) max(var(--sp-4), calc((100% - 780px) / 2)); border-top: 1px solid var(--border); background: var(--bg-elev); }
  .doneState { color: var(--fg-dim); font-size: var(--fs-sm); justify-content: center; text-align: center; }
  textarea { flex: 1; resize: none; max-height: 200px; line-height: 1.45; padding: 8px 12px; border-radius: var(--r-lg); }
  .btns { display: flex; gap: 6px; }
  .btns kbd { background: transparent; border-color: color-mix(in srgb, currentColor 40%, transparent); color: inherit; }
  @media (max-width: 800px) {
    .composer { flex-direction: column; align-items: stretch; padding-bottom: calc(8px + env(safe-area-inset-bottom)); }
    .btns { justify-content: flex-end; }
  }
</style>
