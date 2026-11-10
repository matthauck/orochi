<script lang="ts">
  import { untrack } from 'svelte';
  import { completionsFor, interrupt, sendMessage, store, ui, steerAllQueued, steerQueuedMessage, uploadAttachment, withdrawMessage } from '../lib/app.svelte';
  import { canSendMessage, imageCountLabel, imageFiles, imageItems, planAdd } from '../lib/attachments';
  import { appendRestored, queuedOf, restoreWithSnap } from '../lib/interrupt';
  import { acceptSlash, filterSlash, moveSelection, slashTrigger } from '../lib/slash';
  import { splitCommentRefs } from '../lib/comments';
  import CommentChip from './CommentChip.svelte';
  import type { AttachmentRef, Completions, TaskView } from '../lib/types';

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

  // Texts handed back by an interrupt / withdraw are appended (blank line between), caret at the end;
  // focus is left alone: if the box had it, it keeps it.
  let seenRestore = ui.restore.tick;
  $effect(() => {
    const r = ui.restore;
    if (r.tick === seenRestore) return;
    seenRestore = r.tick;
    untrack(() => {
      if (r.taskId !== task.id) {
        saveDraft(r.taskId, restoreWithSnap(loadDraft(r.taskId), r.texts, r.snap));
        return;
      }
      text = restoreWithSnap(text, r.texts, r.snap);
      queueMicrotask(() => {
        autosize();
        el?.setSelectionRange(text.length, text.length);
      });
    });
  });

  // While the agent works the first Esc (or ctrl-c) interrupts; the next Esc (or one after it stopped)
  // leaves the box. Esc with the agent idle just leaves; ctrl-[ always leaves, never interrupts.
  let interruptSent = false;
  $effect(() => {
    if (!running) interruptSent = false;
  });
  function interruptOnce() {
    interruptSent = true;
    void interrupt(task.id);
  }

  // `/skill` autocomplete. The popup only takes keys while it is open (esc closes it first).
  const mod = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform) ? '⌘' : 'Ctrl';
  let caret = $state(0);
  let completions: Completions | null = $state(null);
  let sel = $state(0);
  let dismissed: number | null = $state(null);
  const trigger = $derived(focused ? slashTrigger(text, caret) : null);
  const items = $derived(trigger && dismissed !== trigger.start ? filterSlash(completions, trigger.query) : []);
  const popupOpen = $derived(items.length > 0);
  $effect(() => {
    if (!trigger) {
      dismissed = null;
      return;
    }
    const id = untrack(() => task.id);
    void completionsFor(id).then((c) => {
      if (c) completions = c;
    });
  });
  $effect(() => {
    void trigger?.query;
    sel = 0;
  });
  $effect(() => {
    void sel;
    void popupOpen;
    queueMicrotask(() => document.getElementById(`slash-opt-${sel}`)?.scrollIntoView({ block: 'nearest' }));
  });
  function syncCaret() {
    caret = el?.selectionStart ?? 0;
  }
  function accept(i: number) {
    const it = items[i];
    if (!trigger || !it) return;
    const r = acceptSlash(text, trigger, it.name);
    text = r.text;
    caret = r.caret;
    queueMicrotask(() => {
      autosize();
      el?.focus();
      el?.setSelectionRange(r.caret, r.caret);
    });
  }

  type Pending = { key: number; file: File; url: string; ref?: AttachmentRef };
  let pending: Pending[] = $state([]);
  const queuedMsgs = $derived(queuedOf(store.transcripts[task.id]));
  const queuedCount = $derived(queuedMsgs.length);
  const multiline = $derived(text.includes('\n'));
  const canSend = $derived(canSendMessage(text, pending.length, sending));

  // ---- image attachments (paste / drop). Uploaded when the message is sent; a ref is kept after
  // a successful upload so a retry after a failed send does not upload again.
  let attachError = $state('');
  let dragging = $state(false);
  let dragDepth = 0;
  let nextKey = 1;
  let errTimer: ReturnType<typeof setTimeout> | undefined;
  function showAttachError(msg: string | null) {
    clearTimeout(errTimer);
    attachError = msg ?? '';
    if (msg) errTimer = setTimeout(() => (attachError = ''), 8000);
  }
  function addFiles(files: File[], note?: string) {
    if (!files.length && !note) return;
    const r = planAdd(pending.length, files);
    showAttachError([note, r.error].filter(Boolean).join('; ') || null);
    for (const file of r.accepted) pending.push({ key: nextKey++, file, url: URL.createObjectURL(file) });
  }
  function removePending(key: number) {
    const i = pending.findIndex((p) => p.key === key);
    if (i < 0) return;
    URL.revokeObjectURL(pending[i].url);
    pending.splice(i, 1);
    showAttachError(null);
  }
  function clearPending() {
    for (const p of pending) URL.revokeObjectURL(p.url);
    pending = [];
  }
  // Pending images belong to the task they were pasted in.
  $effect(() => {
    void task.id;
    untrack(() => {
      clearPending();
      showAttachError(null);
    });
  });
  function onPaste(e: ClipboardEvent) {
    // Only image items are taken over; text paste keeps its default behaviour.
    const files = imageItems<File>(e.clipboardData?.items);
    if (!files.length) return;
    e.preventDefault();
    addFiles(files);
  }
  const hasFiles = (e: DragEvent) => !!e.dataTransfer && Array.from(e.dataTransfer.types).includes('Files');
  function onDragEnter(e: DragEvent) {
    if (!hasFiles(e)) return;
    e.preventDefault();
    dragDepth++;
    dragging = true;
  }
  function onDragOver(e: DragEvent) {
    if (!hasFiles(e)) return;
    e.preventDefault();
    if (e.dataTransfer) e.dataTransfer.dropEffect = 'copy';
  }
  function onDragLeave() {
    dragDepth = Math.max(0, dragDepth - 1);
    if (!dragDepth) dragging = false;
  }
  function onDrop(e: DragEvent) {
    dragDepth = 0;
    dragging = false;
    if (!hasFiles(e)) return;
    e.preventDefault();
    const all = Array.from(e.dataTransfer?.files ?? []);
    const imgs = imageFiles(all);
    addFiles(imgs, all.length > imgs.length ? 'Only image files can be attached' : undefined);
  }

  let alive = true;
  $effect(() => () => {
    alive = false;
  });
  async function send(steer = false) {
    if (!canSend) return;
    sending = true;
    const msg = text;
    const id = task.id;
    const batch = [...pending];
    let ok = false;
    // The box empties now, not when the daemon answers: typing on meanwhile (or switching tasks,
    // which saves the draft) must not keep or lose text. A failed send gives the text back.
    text = '';
    saveDraft(id, '');
    queueMicrotask(autosize);
    try {
      let failed = false;
      for (const p of batch) {
        if (p.ref) continue;
        const ref = await uploadAttachment(task.id, p.file);
        if (!ref) {
          failed = true; // uploadAttachment toasted the reason; everything stays in the box
          break;
        }
        p.ref = ref;
      }
      if (!failed) {
        ok = await sendMessage(task.id, msg, steer && running, batch.map((p) => p.ref as AttachmentRef));
      }
    } finally {
      sending = false;
    }
    if (!ok) {
      if (alive && task.id === id) {
        text = appendRestored(msg, [text]);
        queueMicrotask(autosize);
      } else {
        saveDraft(id, appendRestored(msg, [loadDraft(id)]));
      }
      return;
    }
    lastSent[id] = msg;
    const sent = new Set(batch.map((p) => p.key));
    for (const p of pending) if (sent.has(p.key)) URL.revokeObjectURL(p.url);
    pending = pending.filter((p) => !sent.has(p.key));
    showAttachError(null);
    if (alive) el?.focus();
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
    if (popupOpen && !e.isComposing) {
      const plain = !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey;
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        sel = moveSelection(sel, e.key === 'ArrowDown' ? 1 : -1, items.length);
        return;
      }
      if ((e.key === 'Tab' || e.key === 'Enter') && plain) {
        e.preventDefault();
        accept(sel);
        return;
      }
      if (e.key === 'Escape') {
        // Closes the popup only: no interrupt, the box keeps focus.
        e.preventDefault();
        e.stopPropagation();
        dismissed = trigger?.start ?? null;
        return;
      }
    }
    if (e.key === 'Escape') {
      // Running: the first Esc interrupts (held messages and, if the agent said nothing yet, the
      // last prompt come back into the box); the next one, or Esc while idle, leaves the box.
      e.stopPropagation();
      if (e.isComposing) return;
      if (running && !interruptSent) interruptOnce();
      else el?.blur();
    } else if ((e.key === '[' || e.code === 'BracketLeft') && e.ctrlKey && !e.metaKey && !e.altKey) {
      // ctrl-[ is vim's "leave insert mode": always leaves the box, never interrupts.
      e.preventDefault();
      e.stopPropagation();
      if (!e.isComposing) el?.blur();
    } else if (e.key === 'ArrowLeft' && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey && !e.isComposing && el && el.selectionStart === 0 && el.selectionEnd === 0) {
      // ← with the caret at the very start leaves the box (like `claude agents`); the draft stays.
      e.preventDefault();
      el.blur();
    } else if (e.key === 'c' && e.ctrlKey && !e.metaKey && !e.altKey && running && el && el.selectionStart === el.selectionEnd) {
      // ctrl-c with nothing selected interrupts (with a selection it stays a copy; cmd-c always copies)
      e.preventDefault();
      interruptOnce();
    } else if (e.key === 'Enter' && !e.shiftKey && !e.altKey && !e.isComposing) {
      e.preventDefault();
      // While the agent works, ⌘/ctrl-enter writes to it right away; plain enter holds the message.
      // In an empty box it steers every queued message instead.
      if ((e.metaKey || e.ctrlKey) && running && queuedCount && !text.trim() && !pending.length) void steerAllQueued(task.id);
      else void send(e.metaKey || e.ctrlKey);
    } else if (e.key === 'ArrowUp' && !text && queuedOf(store.transcripts[task.id]).length) {
      // pull the latest still-queued message back for editing (it has not been delivered yet)
      e.preventDefault();
      const q = queuedOf(store.transcripts[task.id]);
      void withdrawMessage(task.id, q[q.length - 1].seq);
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
  {#if queuedMsgs.length}
    <div class="queue" role="status" aria-label="Queued messages">
      <div class="qhead">Queued — sent when the agent finishes</div>
      {#each queuedMsgs as q (q.seq)}
        <div class="qitem">
          <span class="qtext">{#each splitCommentRefs(q.text) as part}{#if 'ref' in part}<CommentChip taskId={task.id} id={part.ref} />{:else}{part.text}{/if}{/each}{#if q.attachments?.length} <span class="qimgs">[{imageCountLabel(q.attachments.length)}]</span>{/if}</span>
          {#if running}<button class="steerq" onclick={() => void steerQueuedMessage(task.id, q.seq)} title="Steer now: send this message to the agent immediately (it reads it at its next tool call; it can no longer be taken back)" aria-label="Steer queued message now">steer now</button>{/if}
          <button class="takeback" onclick={() => void withdrawMessage(task.id, q.seq)} title="Take this message back into the message box" aria-label="Withdraw queued message">x</button>
        </div>
      {/each}
    </div>
  {/if}
  <div class="anchor">
  {#if popupOpen}
    <ul class="slash" id="slash-list" role="listbox" aria-label="Skills and commands">
      {#each items as it, i (it.kind + it.name)}
        <!-- svelte-ignore a11y_click_events_have_key_events -->
        <li id={`slash-opt-${i}`} role="option" aria-selected={i === sel} class:sel={i === sel}
          onmousedown={(e) => e.preventDefault()} onclick={() => accept(i)} onmousemove={() => (sel = i)}>
          <span class="nm">/{#each [...it.name] as ch, ci}{#if it.indices.includes(ci)}<b>{ch}</b>{:else}{ch}{/if}{/each}</span>
          <span class="kind">{it.kind}</span>
          {#if it.description}<span class="desc">{it.description}</span>{/if}
        </li>
      {/each}
      <li class="foot" aria-hidden="true"><kbd>↑</kbd><kbd>↓</kbd> move <kbd>tab</kbd> insert <kbd>esc</kbd> close</li>
    </ul>
  {/if}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="card" class:focused class:running class:dragging
    ondragenter={onDragEnter} ondragover={onDragOver} ondragleave={onDragLeave} ondrop={onDrop}
    onclick={(e) => { if (e.target === e.currentTarget) el?.focus(); }}>
    {#if dragging}<div class="dropHint" aria-hidden="true">Drop images to attach</div>{/if}
    {#if pending.length}
      <ul class="thumbs" aria-label="Attached images">
        {#each pending as p (p.key)}
          <li class="thumb" class:uploaded={!!p.ref}>
            <img src={p.url} alt={p.file.name || 'Pasted image'} />
            <button type="button" class="rm" onclick={() => removePending(p.key)} disabled={sending} aria-label={`Remove ${p.file.name || 'image'}`} title="Remove">x</button>
          </li>
        {/each}
      </ul>
    {/if}
    {#if attachError}<div class="attachErr" role="alert">{attachError}</div>{/if}
    <textarea
      bind:this={el}
      bind:value={text}
      rows="1"
      oninput={() => { autosize(); syncCaret(); }}
      onkeydown={onKey}
      onpaste={onPaste}
      onkeyup={(e) => { if (!popupOpen || (e.key !== 'ArrowUp' && e.key !== 'ArrowDown')) syncCaret(); }}
      onclick={syncCaret}
      onfocus={() => { focused = true; syncCaret(); }}
      onblur={() => (focused = false)}
      role="combobox"
      aria-expanded={popupOpen}
      aria-controls="slash-list"
      aria-autocomplete="list"
      aria-activedescendant={popupOpen ? `slash-opt-${sel}` : undefined}
      aria-label={running ? 'Queue a message for the agent' : 'Message the agent'}
      placeholder={running ? 'Queue a message (sent when the agent finishes)…' : 'Message the agent…'}
      spellcheck="true"
    ></textarea>
    <div class="bar">
      <span class="hint">
        {#if running}
          <span class="live" aria-hidden="true"></span> <kbd>⏎</kbd> queue<span class="sep">·</span><kbd>{mod}⏎</kbd> steer now{#if queuedCount && !text.trim()} (all queued){/if}<span class="sep">·</span><kbd>esc</kbd> interrupt<span class="sep">·</span><kbd>ctrl-[</kbd>/<kbd>←</kbd> leave{#if queuedCount}<span class="sep">·</span><kbd>↑</kbd> take back{/if}
        {:else if focused}
          <kbd>⏎</kbd> send <span class="sep">·</span> <kbd>⇧⏎</kbd> new line{#if !text && lastSent[task.id]}<span class="sep">·</span><kbd>↑</kbd> last message{/if} <span class="sep">·</span> <kbd>esc</kbd>/<kbd>←</kbd> leave
        {:else}
          <kbd>i</kbd> to type
        {/if}
      </span>
      <span class="actions">
        {#if running}
          <button class="stop" onclick={() => interrupt(task.id)} title="Interrupt: esc or ctrl-c in the message box, esc esc outside it. Queued messages (or, if the agent has not answered yet, your last prompt) come back into the box.">
            <svg viewBox="0 0 16 16" aria-hidden="true"><rect x="4" y="4" width="8" height="8" rx="1.5" /></svg>
            Interrupt
          </button>
        {/if}
        {#if running}
          <button class="steer" disabled={!canSend} onclick={() => send(true)} title={`Steer now (${mod}+enter): sent to the agent immediately, it reads it at its next tool call`}>Steer now</button>
        {/if}
        <button class="send" class:ready={canSend} disabled={!canSend} onclick={() => send(false)} title={running ? 'Queue (enter): sent when the agent finishes' : 'Send (enter)'} aria-label={running ? 'Queue message' : 'Send'}>
          {#if sending}
            <span class="spin" aria-hidden="true"></span>
          {:else}
            <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 13V3M3.5 7.5 8 3l4.5 4.5" /></svg>
          {/if}
        </button>
      </span>
    </div>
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

  .queue { margin-bottom: var(--sp-2); padding: 6px 10px; border: 1px dashed var(--border-strong); border-radius: var(--r-lg); background: var(--bg-elev); font-size: var(--fs-sm); }
  .qhead { color: var(--warn); font-weight: 600; font-size: var(--fs-xs); margin-bottom: 3px; }
  .qitem { display: flex; align-items: flex-start; gap: 8px; padding: 2px 0; }
  .qtext { flex: 1; min-width: 0; white-space: pre-wrap; overflow-wrap: anywhere; max-height: 6em; overflow-y: auto; }
  .takeback { padding: 0 6px; height: 18px; line-height: 1; font-size: var(--fs-xs); border-radius: var(--r-pill); border: 1px solid var(--border-strong); background: var(--bg-sunk); color: var(--fg-dim); cursor: pointer; flex: none; }
  .steerq { padding: 0 8px; height: 18px; line-height: 1; font-size: var(--fs-xs); border-radius: var(--r-pill); border: 1px solid var(--border-strong); background: var(--bg-sunk); color: var(--fg-dim); cursor: pointer; flex: none; }
  .steerq:hover { color: var(--fg); border-color: var(--accent); }
  .takeback:hover { color: var(--err); border-color: color-mix(in srgb, var(--err) 40%, var(--border-strong)); }
  .qimgs { color: var(--fg-dim); font-style: italic; }
  .anchor { position: relative; }
  .card { position: relative; }
  .card.dragging { border-color: var(--accent); box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent) 28%, transparent); background: color-mix(in srgb, var(--accent) 6%, var(--bg-elev)); }
  .dropHint { position: absolute; inset: 0; z-index: 2; display: grid; place-items: center; pointer-events: none; border-radius: 14px; font-size: var(--fs-sm); color: var(--accent); background: color-mix(in srgb, var(--bg-elev) 70%, transparent); border: 2px dashed var(--accent); }
  .thumbs { display: flex; flex-wrap: wrap; gap: 8px; margin: 0; padding: 10px 12px 0; list-style: none; }
  .thumb { position: relative; width: 64px; height: 64px; border-radius: var(--r); border: 1px solid var(--border-strong); background: var(--bg-sunk); }
  .thumb img { width: 100%; height: 100%; object-fit: cover; border-radius: inherit; display: block; }
  .thumb .rm { position: absolute; top: -6px; right: -6px; width: 18px; height: 18px; padding: 0; line-height: 1; font-size: 11px; border-radius: 50%; border: 1px solid var(--border-strong); background: var(--bg-elev); color: var(--fg-dim); cursor: pointer; }
  .thumb .rm:hover:not(:disabled) { color: var(--err); border-color: var(--err); }
  .thumb .rm:disabled { opacity: 0.5; cursor: default; }
  .attachErr { margin: 8px 12px 0; padding: 4px 8px; font-size: var(--fs-xs); color: var(--err); background: var(--err-soft); border-radius: var(--r); }
  .slash {
    position: absolute; left: 0; right: 0; bottom: calc(100% + 6px); z-index: 20;
    margin: 0; padding: 4px; list-style: none; max-height: 320px; overflow-y: auto;
    background: var(--bg-elev); border: 1px solid var(--border-strong); border-radius: var(--r-lg);
    box-shadow: 0 10px 30px -12px var(--shadow), 0 2px 6px color-mix(in srgb, black 10%, transparent);
  }
  .slash li { display: flex; align-items: baseline; gap: var(--sp-2); padding: 5px 10px; border-radius: var(--r); cursor: pointer; min-width: 0; }
  .slash li.sel { background: color-mix(in srgb, var(--accent) 16%, transparent); }
  .slash .nm { font-family: var(--mono, ui-monospace, monospace); font-size: var(--fs-sm); flex: none; }
  .slash .nm b { color: var(--accent); font-weight: 700; }
  .slash .kind { font-size: 10px; text-transform: uppercase; letter-spacing: 0.04em; color: var(--fg-faint); flex: none; }
  .slash .desc { color: var(--fg-dim); font-size: var(--fs-xs); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; min-width: 0; }
  .slash .foot { cursor: default; color: var(--fg-faint); font-size: var(--fs-xs); gap: 4px; padding-top: 6px; border-top: 1px solid var(--border); margin-top: 2px; }
  .slash .foot kbd { font-size: 10px; padding: 0 4px; }
  .steer {
    height: 30px; padding: 0 10px; border-radius: var(--r-pill); font-size: var(--fs-sm);
    border: 1px solid var(--border-strong); background: var(--bg-sunk); color: var(--fg-dim);
  }
  .steer:not(:disabled):hover { color: var(--fg); border-color: var(--accent); }
  .steer:disabled { opacity: 0.5; cursor: default; }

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
