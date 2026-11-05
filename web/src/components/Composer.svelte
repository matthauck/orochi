<script lang="ts">
  import { untrack } from 'svelte';
  import { interrupt, sendMessage, ui } from '../lib/app.svelte';
  import type { TaskView } from '../lib/types';

  let { task }: { task: TaskView } = $props();
  let el: HTMLTextAreaElement | undefined = $state();
  let sending = $state(false);
  let focused = $state(false);
  const running = $derived(task.agent_state === 'running');

  // Drafts survive switching tasks and reloads (per task, best effort).
  const draftKey = (id: string) => `orch.draft.${id}`;
  function loadDraft(id: string): string {
    try { return localStorage.getItem(draftKey(id)) ?? ''; } catch { return ''; }
  }
  function saveDraft(id: string, v: string) {
    try { v ? localStorage.setItem(draftKey(id), v) : localStorage.removeItem(draftKey(id)); } catch { /* storage unavailable */ }
  }
  // Last sent message per task, for ↑ recall in an empty box.
  const lastSent: Record<string, string> = {};

  // Initial values only; the effect below follows task changes.
  let shownFor = untrack(() => task.id);
  let text = $state(loadDraft(shownFor));
  $effect(() => {
    const id = task.id;
    if (id !== shownFor) {
      shownFor = id;
      text = loadDraft(id);
      queueMicrotask(autosize);
    }
  });
  $effect(() => saveDraft(shownFor, text));

  let seenTick = ui.composerTick;
  $effect(() => {
    if (ui.composerTick !== seenTick) {
      seenTick = ui.composerTick;
      el?.focus();
    }
  });

  const multiline = $derived(text.includes('\n'));
  const canSend = $derived(!!text.trim() && !sending);

  async function send() {
    if (!canSend) return;
    sending = true;
    const msg = text;
    const ok = await sendMessage(task.id, msg);
    sending = false;
    if (ok) {
      lastSent[task.id] = msg;
      text = '';
      queueMicrotask(autosize);
      el?.focus();
    }
  }
  function autosize() {
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = Math.min(el.scrollHeight, Math.round(window.innerHeight * 0.4)) + 'px';
  }
  $effect(() => {
    void el;
    autosize();
  });
  function onKey(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      el?.blur();
      e.stopPropagation();
    } else if (e.key === 'Enter' && !e.shiftKey && !e.altKey && !e.isComposing) {
      e.preventDefault();
      void send();
    } else if (e.key === 'ArrowUp' && !text && lastSent[task.id]) {
      e.preventDefault();
      text = lastSent[task.id];
      queueMicrotask(() => { autosize(); el?.setSelectionRange(text.length, text.length); });
    }
  }
</script>

{#if task.done_at}
  <div class="dock"><div class="doneState" role="status">This task is done. Messages, approvals and interrupts are disabled; the diff shows its final snapshots.</div></div>
{:else}
<div class="dock">
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="card" class:focused class:running onclick={(e) => { if (e.target === e.currentTarget) el?.focus(); }}>
    <textarea
      bind:this={el}
      bind:value={text}
      rows="1"
      oninput={autosize}
      onkeydown={onKey}
      onfocus={() => (focused = true)}
      onblur={() => (focused = false)}
      aria-label={running ? 'Steer the agent' : 'Message the agent'}
      placeholder={running ? 'Steer the agent…' : 'Message the agent…'}
      spellcheck="true"
    ></textarea>
    <div class="bar">
      <span class="hint">
        {#if running}
          <span class="live" aria-hidden="true"></span> Working · your message waits until it can read it
        {:else if focused}
          <kbd>⏎</kbd> send <span class="sep">·</span> <kbd>⇧⏎</kbd> new line{#if !text && lastSent[task.id]}<span class="sep">·</span><kbd>↑</kbd> last message{/if} <span class="sep">·</span> <kbd>esc</kbd> leave
        {:else}
          <kbd>i</kbd> to type
        {/if}
      </span>
      <span class="actions">
        {#if running}
          <button class="stop" onclick={() => interrupt(task.id)} title="Interrupt (ctrl-c)">
            <svg viewBox="0 0 16 16" aria-hidden="true"><rect x="4" y="4" width="8" height="8" rx="1.5" /></svg>
            Interrupt
          </button>
        {/if}
        <button class="send" class:ready={canSend} disabled={!canSend} onclick={send} title={running ? 'Steer (enter)' : 'Send (enter)'} aria-label={running ? 'Steer' : 'Send'}>
          {#if sending}
            <span class="spin" aria-hidden="true"></span>
          {:else}
            <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 13V3M3.5 7.5 8 3l4.5 4.5" /></svg>
          {/if}
        </button>
      </span>
    </div>
  </div>
  {#if multiline}<span class="sr-only" aria-live="polite">multi-line message</span>{/if}
</div>
{/if}

<style>
  .dock {
    padding: var(--sp-3) max(var(--sp-4), calc((100% - 780px) / 2)) var(--sp-4);
    background: linear-gradient(to bottom, transparent, var(--bg) 40%);
  }
  .doneState { color: var(--fg-dim); font-size: var(--fs-sm); text-align: center; padding: var(--sp-3); border: 1px dashed var(--border); border-radius: var(--r-lg); }

  .card {
    display: flex; flex-direction: column;
    background: var(--bg-elev);
    border: 1px solid var(--border-strong);
    border-radius: 14px;
    box-shadow: 0 1px 2px color-mix(in srgb, black 8%, transparent), 0 6px 20px -10px var(--shadow);
    transition: border-color 140ms ease, box-shadow 140ms ease;
    cursor: text;
  }
  .card.focused {
    border-color: color-mix(in srgb, var(--accent) 70%, var(--border-strong));
    box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent) 18%, transparent), 0 10px 28px -12px var(--shadow);
  }
  .card.running:not(.focused) { border-color: color-mix(in srgb, var(--accent) 35%, var(--border-strong)); }

  textarea,
  textarea:focus {
    border: 0; box-shadow: none; outline: none; background: transparent;
    resize: none; width: 100%;
    padding: 14px 16px 6px;
    font-size: var(--fs-md);
    line-height: 1.55;
    min-height: calc(1.55em + 20px);
    caret-color: var(--accent);
  }
  textarea::placeholder { color: var(--fg-faint); }

  .bar { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); padding: 4px 8px 8px 16px; cursor: default; }
  .hint { color: var(--fg-faint); font-size: var(--fs-xs); display: inline-flex; align-items: center; gap: 5px; min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .hint kbd { font-size: 10.5px; padding: 0 4px; }
  .sep { opacity: 0.6; }
  .live { width: 7px; height: 7px; border-radius: 50%; background: var(--accent); animation: pulse 1.6s ease-in-out infinite; flex: none; }

  .actions { display: flex; align-items: center; gap: 6px; flex: none; }
  .stop {
    display: inline-flex; align-items: center; gap: 5px;
    height: 30px; padding: 0 10px; border-radius: var(--r-pill);
    font-size: var(--fs-sm); color: var(--err);
    background: var(--err-soft); border: 1px solid color-mix(in srgb, var(--err) 30%, transparent);
  }
  .stop svg { width: 12px; height: 12px; fill: currentColor; }
  .stop:hover { background: color-mix(in srgb, var(--err) 18%, transparent); }

  .send {
    width: 32px; height: 32px; padding: 0; border-radius: 50%;
    display: grid; place-items: center;
    border: 1px solid var(--border-strong); background: var(--bg-sunk); color: var(--fg-faint);
    transition: background 120ms ease, color 120ms ease, transform 120ms ease, border-color 120ms ease;
  }
  .send svg { width: 15px; height: 15px; fill: none; stroke: currentColor; stroke-width: 2; stroke-linecap: round; stroke-linejoin: round; }
  .send.ready { background: var(--accent); border-color: var(--accent); color: var(--accent-fg); cursor: pointer; }
  .send.ready:hover { transform: translateY(-1px); }
  .send.ready:active { transform: translateY(0) scale(0.96); }
  .send:disabled { cursor: default; }
  .spin { width: 14px; height: 14px; border-radius: 50%; border: 2px solid currentColor; border-right-color: transparent; animation: spin 700ms linear infinite; }

  .sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); }

  @keyframes pulse { 0%, 100% { opacity: 0.35; } 50% { opacity: 1; } }
  @keyframes spin { to { transform: rotate(360deg); } }
  @media (prefers-reduced-motion: reduce) {
    .live, .spin { animation: none; }
    .card, .send { transition: none; }
  }
  @media (max-width: 800px) {
    .dock { padding: var(--sp-2) var(--sp-3) calc(var(--sp-3) + env(safe-area-inset-bottom)); }
    .hint { display: none; }
    .bar { justify-content: flex-end; }
  }
</style>
