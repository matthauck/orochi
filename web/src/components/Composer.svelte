<script lang="ts">
  import { untrack } from 'svelte';
  import { completionsFor, interrupt, runShell, sendMessage, store, toast, ui, steerAllQueued, steerQueuedMessage, uploadAttachment, withdrawMessage } from '../lib/app.svelte';
  import { runCommand } from '../lib/commands';
  import { orochiSlash, withOrochiSlash } from '../lib/slash';
  import { can, capsOf } from '../lib/capabilities';
  import { attachToDraft, shellCommand } from '../lib/shell';
  import { attachmentCountLabel, canSendMessage, fileBadge, fileItems, formatBytes, isInlineImage, planAdd } from '../lib/attachments';
  import { appendRestored, queuedOf } from '../lib/interrupt';
  import { expandPastesWithSpans, livePastes, nextPasteId, placeholder, shouldCollapse, type Pastes } from '../lib/pastes';
  import { splitCommentRefs } from '../lib/comments';
  import { inOpenFence } from '../lib/lineedit';
  import { clockTime } from '../lib/format';
  import SlashComplete from './SlashComplete.svelte';
  import EmojiComplete from './EmojiComplete.svelte';
  import CommentChip from './CommentChip.svelte';
  import type { AttachmentRef, TaskView } from '../lib/types';

  let { task }: { task: TaskView } = $props();
  let el: HTMLTextAreaElement | undefined = $state();
  let sending = $state(false);
  let focused = $state(false);
  const running = $derived(task.agent_state === 'running');

  // Drafts survive switching tasks and reloads (per task, best effort).
  const draftKey = (id: string) => `orochi.draft.${id}`;
  function loadDraft(id: string): string {
    try { return localStorage.getItem(draftKey(id)) ?? ''; } catch { return ''; }
  }
  function saveDraft(id: string, v: string) {
    try { v ? localStorage.setItem(draftKey(id), v) : localStorage.removeItem(draftKey(id)); } catch { /* storage unavailable */ }
  }
  // Large pastes: the box shows `[Pasted text #1 +11 lines]`, the text lives here (per task, saved
  // with the draft) and is put back in place when the message is sent.
  const pastesKey = (id: string) => `orochi.pastes.${id}`;
  function loadPastes(id: string): Pastes {
    try { return JSON.parse(localStorage.getItem(pastesKey(id)) ?? '{}') as Pastes; } catch { return {}; }
  }
  function savePastes(id: string, draft: string, p: Pastes) {
    const live = livePastes(draft, p);
    try { Object.keys(live).length ? localStorage.setItem(pastesKey(id), JSON.stringify(live)) : localStorage.removeItem(pastesKey(id)); } catch { /* storage unavailable */ }
  }
  // Last sent message per task (expanded), for ↑ recall in an empty box.
  const lastSent: Record<string, string> = {};

  // Initial values only; the effect below follows task changes.
  let shownFor = untrack(() => task.id);
  let text = $state(loadDraft(shownFor));
  let pastes: Pastes = $state(loadPastes(shownFor));
  $effect(() => {
    const id = task.id;
    if (id !== shownFor) {
      shownFor = id;
      text = loadDraft(id);
      pastes = loadPastes(id);
      queueMicrotask(autosize);
    }
  });
  $effect(() => {
    saveDraft(shownFor, text);
    savePastes(shownFor, text, pastes);
  });

  let seenTick = ui.composerTick;
  $effect(() => {
    if (ui.composerTick !== seenTick) {
      seenTick = ui.composerTick;
      el?.focus();
    }
  });
  // A focus request for this task made before this composer existed (a session just started from a PR).
  $effect(() => {
    if (el && ui.composerFocusFor === task.id) {
      ui.composerFocusFor = null;
      el.focus();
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
        saveDraft(r.taskId, appendRestored(loadDraft(r.taskId), r.texts));
        return;
      }
      text = appendRestored(text, r.texts);
      queueMicrotask(() => {
        autosize();
        el?.setSelectionRange(text.length, text.length);
      });
    });
  });

  // "Send to agent" on a shell run: attach it as a collapsed block (expanded when sent).
  let seenInsert = ui.composerInsert.tick;
  $effect(() => {
    const r = ui.composerInsert;
    if (r.tick === seenInsert) return;
    seenInsert = r.tick;
    untrack(() => {
      if (r.taskId !== task.id) {
        const d = attachToDraft(loadDraft(r.taskId), loadPastes(r.taskId), r.text);
        saveDraft(r.taskId, d.text);
        savePastes(r.taskId, d.text, d.pastes);
        return;
      }
      const d = attachToDraft(text, pastes, r.text);
      pastes = d.pastes;
      text = d.text;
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

  // `/skill` autocomplete: SlashComplete listens to the textarea (and takes Esc first while open).
  const loadCompletions = () => completionsFor(task.id).then((c) => withOrochiSlash(c, capsOf(task, ui.options)));

  /** `url` (a preview blob URL) only for inline images; other files show as a chip. */
  type Pending = { key: number; file: File; url?: string; ref?: AttachmentRef };
  let pending: Pending[] = $state([]);
  const queuedMsgs = $derived(queuedOf(store.transcripts[task.id]));
  const queuedCount = $derived(queuedMsgs.length);
  const multiline = $derived(text.includes('\n'));
  // `!command` runs in the worktree instead of going to the agent (attachments stay for the next message).
  // A mobile client cannot run `!` shell commands: the text goes to the agent as typed.
  const shellOf = (t: string) => (ui.whoami.scope === 'mobile' ? null : shellCommand(t));
  const shellCmd = $derived(shellOf(text));
  const canSend = $derived(shellCmd !== null ? !!shellCmd && !sending : canSendMessage(text, pending.length, sending));

  // ---- attachments (paste / drop / pick): images inline, any other file by path. Uploaded when the message is sent; a ref is kept after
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
    for (const file of r.accepted) pending.push({ key: nextKey++, file, url: isInlineImage(file.type) ? URL.createObjectURL(file) : undefined });
  }
  function removePending(key: number) {
    const i = pending.findIndex((p) => p.key === key);
    if (i < 0) return;
    if (pending[i].url) URL.revokeObjectURL(pending[i].url!);
    pending.splice(i, 1);
    showAttachError(null);
  }
  function clearPending() {
    for (const p of pending) if (p.url) URL.revokeObjectURL(p.url);
    pending = [];
  }
  // Pending files belong to the task they were pasted in. Each `task_updated` replaces the `task`
  // object (and reruns this effect), so compare ids: only a switch to another task clears them.
  let pendingFor = untrack(() => task.id);
  $effect(() => {
    const id = task.id;
    if (id === pendingFor) return;
    pendingFor = id;
    untrack(() => {
      clearPending();
      showAttachError(null);
    });
  });
  function onPaste(e: ClipboardEvent) {
    // File items become attachments; a large text paste collapses into a placeholder; smaller
    // text paste keeps its default behaviour.
    const files = fileItems<File>(e.clipboardData?.items);
    if (files.length) {
      e.preventDefault();
      addFiles(files);
      return;
    }
    const pasted = (e.clipboardData?.getData('text/plain') ?? '').replace(/\r\n?/g, '\n');
    if (!el || !shouldCollapse(pasted)) return;
    e.preventDefault();
    const n = nextPasteId(text, pastes);
    pastes[n] = pasted;
    el.setRangeText(placeholder(n, pasted), el.selectionStart, el.selectionEnd, 'end');
    text = el.value;
    queueMicrotask(autosize);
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
    addFiles(Array.from(e.dataTransfer?.files ?? []));
  }
  let picker: HTMLInputElement | undefined = $state();
  function onPick() {
    addFiles(Array.from(picker?.files ?? []));
    if (picker) picker.value = '';
    el?.focus();
  }

  let alive = true;
  $effect(() => () => {
    alive = false;
  });
  /** `atReset`: hold the message until the usage window resets (alt-enter, the clock button). */
  async function send(steer = false, atReset = false) {
    if (!canSend) return;
    // `/rewind`, `/fork`: orochi's own commands, never sent to the agent.
    const ownCmd = shellCmd === null && pending.length === 0 && !atReset ? orochiSlash(text) : null;
    // Unsupported by this task's backend: it goes to the agent as plain text.
    const own = ownCmd && can(task, ownCmd === 'task.rewind' ? 'rewind' : 'fork', ui.options) ? ownCmd : null;
    if (own) {
      if (runCommand(own)) {
        text = '';
        saveDraft(task.id, '');
        queueMicrotask(autosize);
      } else {
        toast(own === 'task.rewind' ? 'Rewind waits until the agent is idle and nothing is held' : 'Nothing to fork', 'error');
      }
      return;
    }
    sending = true;
    const msg = text;
    const sentPastes = { ...pastes };
    const { text: full, spans } = expandPastesWithSpans(msg, sentPastes);
    const id = task.id;
    const shell = atReset ? null : shellOf(full);
    const batch = shell !== null ? [] : [...pending];
    let ok = false;
    // The box empties now, not when the daemon answers: typing on meanwhile (or switching tasks,
    // which saves the draft) must not keep or lose text. A failed send gives the text back.
    text = '';
    saveDraft(id, '');
    queueMicrotask(autosize);
    try {
      let failed = shell !== null;
      if (shell !== null) ok = await runShell(task.id, shell);
      for (const p of batch) {
        if (p.ref) continue;
        const ref = await uploadAttachment(task.id, p.file, p.file.name || undefined);
        if (!ref) {
          failed = true; // uploadAttachment toasted the reason; everything stays in the box
          break;
        }
        p.ref = ref;
      }
      if (!failed) {
        ok = await sendMessage(task.id, full, steer && running && !atReset, batch.map((p) => p.ref as AttachmentRef), spans, atReset);
      }
    } finally {
      sending = false;
    }
    if (!ok) {
      if (alive && task.id === id) {
        pastes = { ...sentPastes, ...pastes };
        text = appendRestored(msg, [text]);
        queueMicrotask(autosize);
      } else {
        const draft = appendRestored(msg, [loadDraft(id)]);
        saveDraft(id, draft);
        savePastes(id, draft, { ...sentPastes, ...loadPastes(id) });
      }
      return;
    }
    lastSent[id] = full;
    const sent = new Set(batch.map((p) => p.key));
    for (const p of pending) if (sent.has(p.key) && p.url) URL.revokeObjectURL(p.url);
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
    if (e.key === 'Escape') {
      // Running: the first Esc interrupts (held messages, or an unanswered prompt the daemon
      // rewinds out of the conversation, come back into the box); the next one, or Esc while
      // idle, leaves the box.
      e.stopPropagation();
      // A held-down Esc (e.g. one that closed a dialog and kept repeating into the box) never interrupts.
      if (e.isComposing || e.repeat) return;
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
    } else if (e.key === 'Enter' && e.altKey && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.isComposing && shellCmd === null) {
      // alt-enter: send it when the usage window resets
      e.preventDefault();
      void send(false, true);
    } else if (e.key === 'Enter' && !e.shiftKey && !e.altKey && !e.isComposing) {
      // Inside an unclosed ``` block plain enter is a newline (the default); ⌘/ctrl-enter still sends.
      if (!e.metaKey && !e.ctrlKey && el && el.selectionStart === el.selectionEnd && inOpenFence(text, el.selectionStart)) return;
      e.preventDefault();
      // While the agent works, plain enter writes to it right away (steer, like a comment's send now);
      // ⌘/ctrl-enter holds the message until the turn ends. In an empty box enter steers every queued message.
      const queue = e.metaKey || e.ctrlKey;
      if (!queue && running && queuedCount && !text.trim() && !pending.length) void steerAllQueued(task.id);
      else void send(!queue);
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
      <div class="qhead">{#if queuedMsgs.every((q) => q.deliver_at)}Scheduled — sent when the usage window resets{:else}Queued — sent when the agent finishes{#if queuedMsgs.some((q) => q.deliver_at)}, or at the usage reset{/if}{/if}</div>
      {#each queuedMsgs as q (q.seq)}
        <div class="qitem">
          {#if q.deliver_at}<span class="qwhen" title="Sent when the usage window resets (later if a limit still holds then)">at {clockTime(q.deliver_at)}</span>{/if}
          <span class="qtext">{#each splitCommentRefs(q.text) as part}{#if 'ref' in part}<CommentChip taskId={task.id} id={part.ref} />{:else}{part.text}{/if}{/each}{#if q.attachments?.length} <span class="qimgs">[{attachmentCountLabel(q.attachments)}]</span>{/if}</span>
          {#if q.deliver_at}<button class="steerq" onclick={() => void steerQueuedMessage(task.id, q.seq)} title="Send it now instead of at the usage reset" aria-label="Send scheduled message now">send now</button>
          {:else if running}<button class="steerq" onclick={() => void steerQueuedMessage(task.id, q.seq)} title="Steer now: send this message to the agent immediately (it reads it at its next tool call; it can no longer be taken back)" aria-label="Steer queued message now">steer now</button>{/if}
          <button class="takeback" onclick={() => void withdrawMessage(task.id, q.seq)} title="Take this message back into the message box" aria-label="Withdraw queued message">x</button>
        </div>
      {/each}
    </div>
  {/if}
  <div class="anchor">
  <SlashComplete {el} bind:value={text} load={loadCompletions} onaccept={autosize} />
  <EmojiComplete {el} bind:value={text} onaccept={autosize} />
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="card" class:focused class:running class:dragging class:shell={shellCmd !== null}
    ondragenter={onDragEnter} ondragover={onDragOver} ondragleave={onDragLeave} ondrop={onDrop}
    onclick={(e) => { if (e.target === e.currentTarget) el?.focus(); }}>
    {#if dragging}<div class="dropHint" aria-hidden="true">Drop files to attach</div>{/if}
    {#if pending.length}
      <ul class="thumbs" aria-label="Attached files">
        {#each pending as p (p.key)}
          {#if p.url}
            <li class="thumb" class:uploaded={!!p.ref}>
              <button type="button" class="view" onclick={() => p.url && (ui.imageView = { src: p.url, alt: p.file.name || 'Pasted image', name: p.file.name || undefined })} title="View full size"><img src={p.url} alt={p.file.name || 'Pasted image'} /></button>
              <button type="button" class="rm" onclick={() => removePending(p.key)} disabled={sending} aria-label={`Remove ${p.file.name || 'image'}`} title="Remove">x</button>
            </li>
          {:else}
            <li class="thumb fileChip" class:uploaded={!!p.ref} title={`${p.file.name} (${p.file.type || 'unknown type'}, ${formatBytes(p.file.size)}). The agent reads it from disk.`}>
              <span class="badge" aria-hidden="true">{fileBadge(p.file.name, p.file.type)}</span>
              <span class="fmeta"><span class="fname">{p.file.name || 'file'}</span><span class="fsize">{formatBytes(p.file.size)}</span></span>
              <button type="button" class="rm" onclick={() => removePending(p.key)} disabled={sending} aria-label={`Remove ${p.file.name || 'file'}`} title="Remove">x</button>
            </li>
          {/if}
        {/each}
      </ul>
    {/if}
    {#if attachError}<div class="attachErr" role="alert">{attachError}</div>{/if}
    <textarea
      bind:this={el}
      bind:value={text}
      rows="1"
      oninput={autosize}
      onkeydown={onKey}
      onpaste={onPaste}
      onfocus={() => (focused = true)}
      onblur={() => (focused = false)}
      aria-label={shellCmd !== null ? 'Shell command to run in the worktree' : running ? 'Steer the agent' : 'Message the agent'}
      placeholder={running ? 'Steer the agent (it reads this at its next tool call)…' : 'Message the agent…'}
      spellcheck="true"
      enterkeyhint={shellCmd !== null ? 'go' : 'send'}
    ></textarea>
    <div class="bar">
      <span class="hint">
        {#if shellCmd !== null}
          <span class="shellTag">! shell</span> <kbd>⏎</kbd> run in the worktree<span class="sep">·</span>the agent does not see it
        {:else if running}
          <span class="live" aria-hidden="true"></span> <kbd>⏎</kbd> steer now{#if queuedCount && !text.trim()} (all queued){/if}<span class="sep">·</span><kbd>ctrl⏎</kbd> queue<span class="sep">·</span><kbd>esc</kbd> interrupt<span class="sep">·</span><kbd>ctrl-[</kbd>/<kbd>←</kbd> leave{#if queuedCount}<span class="sep">·</span><kbd>↑</kbd> take back{/if}
        {:else if focused}
          <kbd>⏎</kbd> send <span class="sep">·</span> <kbd>⇧⏎</kbd> new line <span class="sep">·</span> <kbd>alt⏎</kbd> at usage reset{#if !text && lastSent[task.id]}<span class="sep">·</span><kbd>↑</kbd> last message{/if} <span class="sep">·</span> <kbd>esc</kbd>/<kbd>←</kbd> leave
        {:else}
          <kbd>i</kbd> to type
        {/if}
      </span>
      <span class="actions">
        <input bind:this={picker} type="file" multiple hidden onchange={onPick} />
        <button type="button" class="attach" onclick={() => picker?.click()} disabled={sending} title="Attach files (or paste / drop them onto the box)" aria-label="Attach files">
          <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M13.5 7.5 8.3 12.7a3.2 3.2 0 0 1-4.5-4.5l5.6-5.6a2.1 2.1 0 0 1 3 3L6.8 11.2a1.1 1.1 0 0 1-1.5-1.5L10.4 4.6" /></svg>
        </button>
        {#if running}
          <button class="stop" onclick={() => interrupt(task.id, { keepQueued: true })} title="Interrupt and send your queued messages now. (esc or ctrl-c in the message box, esc esc outside it, interrupts and puts queued messages back into the box instead.)">
            <svg viewBox="0 0 16 16" aria-hidden="true"><rect x="4" y="4" width="8" height="8" rx="1.5" /></svg>
            Interrupt
          </button>
        {/if}
        {#if running}
          <button class="steer" disabled={!canSend} onclick={() => send(false)} title="Queue (ctrl+enter): sent when the agent finishes">Queue</button>
        {/if}
        {#if shellCmd === null}
          <button type="button" class="attach" disabled={!canSend} onclick={() => send(false, true)} title="Send at the usage reset (alt+enter): held until the plan's usage window resets, then sent" aria-label="Send at the usage reset">
            <svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="5.5" /><path d="M8 5v3l2 1.5" /></svg>
          </button>
        {/if}
        <button class="send" class:ready={canSend} disabled={!canSend} onclick={() => send(true)} title={running ? 'Steer now (enter): sent to the agent immediately, it reads it at its next tool call' : 'Send (enter)'} aria-label={running ? 'Steer now' : 'Send'}>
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
  .takeback { padding: 0 6px; height: 18px; line-height: 1; font-size: var(--fs-xs); border-radius: var(--r-pill); border: 0; background: var(--ctl); color: var(--fg-dim); cursor: pointer; flex: none; }
  .qwhen { flex: none; font-size: var(--fs-xs); color: var(--accent); font-variant-numeric: tabular-nums; }
  .steerq { padding: 0 8px; height: 18px; line-height: 1; font-size: var(--fs-xs); border-radius: var(--r-pill); border: 0; background: var(--ctl); color: var(--fg-dim); cursor: pointer; flex: none; }
  .steerq:hover { color: var(--fg); border-color: var(--accent); }
  .takeback:hover { color: var(--err); border-color: color-mix(in srgb, var(--err) 40%, var(--border-strong)); }
  .qimgs { color: var(--fg-dim); font-style: italic; }
  .anchor { position: relative; }
  .card { position: relative; }
  .card.dragging { border-color: var(--accent); box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent) 28%, transparent); background: color-mix(in srgb, var(--accent) 6%, var(--bg-elev)); }
  .dropHint { position: absolute; inset: 0; z-index: 2; display: grid; place-items: center; pointer-events: none; border-radius: 14px; font-size: var(--fs-sm); color: var(--accent); background: color-mix(in srgb, var(--bg-elev) 70%, transparent); border: 2px dashed var(--accent); }
  .thumbs { display: flex; flex-wrap: wrap; gap: 8px; margin: 0; padding: 10px 12px 0; list-style: none; }
  .thumb { position: relative; width: 64px; height: 64px; border-radius: var(--r); border: 1px solid var(--border); background: var(--bg-sunk); }
  .thumb .view { display: block; width: 100%; height: 100%; padding: 0; border: 0; border-radius: inherit; background: none; cursor: zoom-in; }
  .thumb img { width: 100%; height: 100%; object-fit: cover; border-radius: inherit; display: block; }
  .thumb .rm { position: absolute; top: -6px; right: -6px; width: 18px; height: 18px; padding: 0; line-height: 1; font-size: 11px; border-radius: 50%; border: 1px solid var(--border); background: var(--bg-elev); color: var(--fg-dim); cursor: pointer; }
  .thumb .rm:hover:not(:disabled) { color: var(--err); border-color: var(--err); }
  .thumb .rm:disabled { opacity: 0.5; cursor: default; }
  .fileChip { width: auto; max-width: 220px; display: flex; align-items: center; gap: 8px; padding: 0 12px 0 6px; }
  .fileChip .badge { flex: none; min-width: 32px; height: 30px; padding: 0 4px; display: grid; place-items: center; border-radius: calc(var(--r) - 2px); background: color-mix(in srgb, var(--accent) 14%, var(--bg-elev)); color: var(--accent); font-size: 10px; font-weight: 600; letter-spacing: 0.03em; }
  .fmeta { display: flex; flex-direction: column; min-width: 0; line-height: 1.25; }
  .fname { font-size: var(--fs-sm); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .fsize { font-size: var(--fs-xs); color: var(--fg-faint); }
  .attach { width: 30px; height: 30px; padding: 0; display: grid; place-items: center; border-radius: 50%; border: 1px solid transparent; background: transparent; color: var(--fg-dim); cursor: pointer; }
  .attach svg { width: 16px; height: 16px; fill: none; stroke: currentColor; stroke-width: 1.4; stroke-linecap: round; stroke-linejoin: round; }
  .attach:not(:disabled):hover { color: var(--fg); border-color: var(--border); }
  .attach:disabled { opacity: 0.5; cursor: default; }
  .attachErr { margin: 8px 12px 0; padding: 4px 8px; font-size: var(--fs-xs); color: var(--err); background: var(--err-soft); border-radius: var(--r); }
  .steer {
    height: 30px; padding: 0 10px; border-radius: var(--r-pill); font-size: var(--fs-sm);
    border: 1px solid var(--border); background: var(--bg-sunk); color: var(--fg-dim);
  }
  .steer:not(:disabled):hover { color: var(--fg); border-color: var(--accent); }
  .steer:disabled { opacity: 0.5; cursor: default; }

  .card {
    display: flex; flex-direction: column;
    background: var(--bg-elev);
    border: 1px solid var(--border);
    border-radius: 14px;
    box-shadow: var(--shadow-sm);
    transition: border-color var(--ease), box-shadow var(--ease);
    cursor: text;
  }
  .card.focused {
    border-color: color-mix(in srgb, var(--accent) 60%, var(--border));
    box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent) 16%, transparent), var(--shadow-sm);
  }
  .card.running:not(.focused) { border-color: color-mix(in srgb, var(--accent) 35%, var(--border)); }
  /* `!` shell mode, like Claude Code's bash mode */
  .card.shell, .card.shell.focused { border-color: color-mix(in srgb, var(--warn) 70%, var(--border)); box-shadow: 0 0 0 3px color-mix(in srgb, var(--warn) 16%, transparent), var(--shadow-sm); }
  .card.shell textarea { font-family: var(--mono); caret-color: var(--warn); }
  .shellTag { flex: none; padding: 0 6px; border-radius: var(--r-pill); font-family: var(--mono); font-weight: 600; color: var(--warn); background: color-mix(in srgb, var(--warn) 14%, transparent); }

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
    background: var(--err-soft); border: 0;
  }
  .stop svg { width: 12px; height: 12px; fill: currentColor; }
  .stop:hover { background: color-mix(in srgb, var(--err) 18%, transparent); }

  .send {
    width: 32px; height: 32px; padding: 0; border-radius: 50%;
    display: grid; place-items: center;
    border: 0; background: var(--ctl); color: var(--fg-faint);
    transition: background-color var(--ease), color var(--ease), transform var(--ease);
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
    .dock { padding: var(--sp-2) max(var(--sp-3), env(safe-area-inset-right)) calc(var(--sp-2) + env(safe-area-inset-bottom)) max(var(--sp-3), env(safe-area-inset-left)); }
    textarea { font-size: 16px; }
    .attach, .send { width: 44px; height: 44px; }
    .steer { height: 44px; }
    .thumb .rm { width: 28px; height: 28px; top: -10px; right: -10px; }
    .takeback, .steerq { height: 32px; padding: 0 12px; }
    .hint { display: none; }
    .bar { justify-content: flex-end; }
  }
</style>
