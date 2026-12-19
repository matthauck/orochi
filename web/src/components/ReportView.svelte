<script lang="ts">
  // The Report tab (docs/report.md): decisions, review results and follow-ups the agent recorded, answered here
  // and sent back to it in one message.
  import { tick } from 'svelte';
  import { commentOnReportItem, diffSel, pendingComments, openReportRef, openTask, reportComments, reportCtl, reportFor, reportJump, respondReport, sendReport, setFollowUpStatus, shownStatus, startTaskFromFollowUp, store, toast, ui, type ReportAct } from '../lib/app.svelte';
  import { CHOICES, ASK_LABEL, CHOICE_KEY, STATUS_LABEL, asksUser, awaitingCount, awaitsYou, choiceLabel, isPending, keyHints, navOrder, parseRef, pendingCount, proposedCount, refLabel, sections } from '../lib/report';
  import CommentCard from './CommentCard.svelte';
  import CommentEditor from './CommentEditor.svelte';
  import { relTime } from '../lib/format';
  import type { ReportChoice, ReportItem, TaskView } from '../lib/types';

  let { task }: { task: TaskView } = $props();

  const items = $derived(reportFor(task.id));
  const sec = $derived(sections(items));
  const awaiting = $derived(awaitingCount(items));
  const proposed = $derived(proposedCount(items));
  const pending = $derived(pendingCount(items));
  let showSuperseded = $state(false);
  let showClosed = $state(false);
  const order = $derived(navOrder(sec, { superseded: showSuperseded, closed: showClosed }));

  let selected = $state<string | null>(null);
  let expanded = $state<Set<string>>(new Set());
  /** The item whose note field is open, and its draft. */
  let noting = $state<string | null>(null);
  let note = $state('');
  let noteEl = $state<HTMLTextAreaElement | null>(null);
  let sending = $state(false);
  let scroller = $state<HTMLElement | null>(null);

  const byId = (id: string | null) => (id ? items.find((i) => i.id === id) : undefined);
  const titleOf = (id: string | null) => byId(id)?.title;
  const reviewTally = $derived.by(() => {
    const r = items.filter((i) => i.kind === 'review');
    return { fixed: r.filter((i) => i.status === 'fixed').length, declined: r.filter((i) => i.status === 'declined').length };
  });

  function select(id: string, reveal = true) {
    selected = id;
    if (reveal) void tick().then(() => scroller?.querySelector<HTMLElement>(`[data-item="${id}"]`)?.scrollIntoView({ block: 'nearest' }));
  }
  function toggle(id: string) {
    const next = new Set(expanded);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    expanded = next;
    if (noting === id && !next.has(id)) noting = null;
  }
  function move(dir: 1 | -1) {
    if (!order.length) return;
    const i = order.findIndex((x) => x.id === selected);
    const n = i < 0 ? (dir === 1 ? 0 : order.length - 1) : Math.max(0, Math.min(order.length - 1, i + dir));
    select(order[n].id);
  }

  async function openNote(it: ReportItem) {
    if (!expanded.has(it.id)) toggle(it.id);
    noting = it.id;
    note = it.response?.sent_at ? '' : (it.response?.note ?? '');
    await tick();
    noteEl?.focus();
  }
  /** Save the note: a decision's note is a change request; on a review item it rides on the chosen response. */
  async function saveNote(it: ReportItem) {
    const text = note.trim();
    if (it.kind === 'decision') {
      if (!text) return toast('Say what to change');
      if (await respondReport(it, 'change', text)) noting = null;
      return;
    }
    const choice: ReportChoice = (isPending(it) && it.response?.choice) || 'accept';
    if (await respondReport(it, choice, text)) noting = null;
  }

  /** Pick a response; picking the pending one again clears it. */
  async function choose(it: ReportItem, choice: ReportChoice) {
    if (it.source) return toast('Answer this in its subtask');
    if (!CHOICES[it.kind].includes(choice)) return;
    if (choice === 'change') return openNote(it);
    if (isPending(it) && it.response?.choice === choice) return void respondReport(it, null);
    await respondReport(it, choice, isPending(it) ? (it.response?.note ?? undefined) : undefined);
  }

  /** Open a comment thread on the item: the editor shows under it. */
  async function startComment(it: ReportItem) {
    if (!expanded.has(it.id)) toggle(it.id);
    noting = null;
    commentOnReportItem(it);
  }

  /** A key on the selected item. Keys an item does not take say so instead of doing nothing. */
  function act(what: ReportAct) {
    const it = byId(selected);
    if (!it) return order.length ? select(order[0].id) : undefined;
    if (what === 'open') return openItem(it);
    if (what === 'comment') return void startComment(it);
    if (it.kind === 'follow_up') {
      if (what === 'task') return it.status === 'open' ? startTaskFromFollowUp(it) : toast('Reopen the follow-up to start a task from it');
      if (what === 'decline') return void setFollowUpStatus(it, it.status === 'dismissed' ? 'open' : 'dismissed');
      return toast('A follow-up takes no response: d dismisses it, t starts a task, c comments');
    }
    if (it.source) return toast('Answer this in its subtask');
    if (what === 'undo') return isPending(it) ? void respondReport(it, null) : toast('No pending response to clear');
    if (what === 'task') return toast('Only a follow-up starts a task');
    if (what === 'change' && it.kind === 'review') return void openNote(it);
    if (!CHOICES[it.kind].includes(what)) return toast(it.kind === 'decision' ? 'A decision takes accept (a) or change (e)' : 'A review item takes accept (a), fix (f) or leave (d)');
    void choose(it, what);
  }
  function openItem(it: ReportItem) {
    if (it.source) return openTask(it.source.task_id, { focusPane: true });
    if (it.refs[0]) return openReportRef(parseRef(it.refs[0]).path);
    toggle(it.id);
  }

  async function send() {
    if (sending || !pending) return;
    sending = true;
    await sendReport(task.id);
    sending = false;
  }

  // Reveal what a comment chip, the tray or a `[r:<id>]` link asked for: open its item, focus the comment.
  $effect(() => {
    const id = reportJump.item;
    if (!id || !items.some((i) => i.id === id)) return;
    const comment = reportJump.comment;
    reportJump.item = null;
    reportJump.comment = null;
    if (sec.superseded.some((i) => i.id === id)) showSuperseded = true;
    if (sec.closed.some((i) => i.id === id)) showClosed = true;
    if (!expanded.has(id)) toggle(id);
    select(id);
    if (comment) void tick().then(() => {
      const el = scroller?.querySelector<HTMLElement>(`[data-comment="${comment}"]`);
      el?.scrollIntoView({ block: 'nearest' });
      el?.focus();
    });
  });

  $effect(() => {
    reportCtl.move = move;
    reportCtl.toggle = () => { if (selected) toggle(selected); else move(1); };
    reportCtl.act = act;
    return () => { reportCtl.move = undefined; reportCtl.toggle = undefined; reportCtl.act = undefined; };
  });
  // Keep a selection that still exists; land on the first item that awaits the user.
  $effect(() => {
    if (selected && order.some((i) => i.id === selected)) return;
    const first = order.find(awaitsYou) ?? order[0];
    selected = first?.id ?? null;
  });

  function noteKey(e: KeyboardEvent, it: ReportItem) {
    if (e.isComposing) return;
    if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); e.stopPropagation(); void saveNote(it); }
    else if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); noting = null; ui.focus = 'pane'; }
  }
  const subtaskGone = (it: ReportItem) => !!it.source && !store.tasks[it.source.task_id];
</script>

{#snippet mark(it: ReportItem)}
  <span class="mark {it.kind} {it.status}" class:important={it.severity === 'important'} aria-hidden="true">
    {#if it.status === 'fixed' || it.status === 'done'}
      <svg viewBox="0 0 16 16"><path d="m4 8.5 2.6 2.5L12 5.5" /></svg>
    {:else if it.status === 'declined' || it.status === 'dismissed'}
      <svg viewBox="0 0 16 16"><path d="M5 8h6" /></svg>
    {:else if it.status === 'superseded'}
      <svg viewBox="0 0 16 16"><path d="M4.5 11.5 11.5 4.5" /></svg>
    {/if}
  </span>
{/snippet}

{#snippet row(it: ReportItem)}
  {@const open = expanded.has(it.id)}
  {@const resp = it.response}
  {@const thread = reportComments(task.id, it.id)}
  {@const writing = diffSel.editor?.reportItem === it.id && diffSel.editor.mode !== 'edit' ? diffSel.editor : null}
  <li class="item {it.kind} s-{it.status}" class:sel={selected === it.id} class:open class:awaits={awaitsYou(it)} data-item={it.id}>
    <button class="line" aria-expanded={open} onclick={() => { select(it.id, false); toggle(it.id); ui.focus = 'pane'; }}>
      {@render mark(it)}
      <span class="title">{it.title}</span>
      <span class="tail">
        {#if it.severity === 'important' && !asksUser(it)}<span class="tag imp">important</span>{/if}
        {#if it.source}<span class="tag src" title="Shared by subtask {it.source.title}">↥ {it.source.title}</span>{/if}
        {#if thread.length}<span class="tag talk" class:pend={thread.some((c) => shownStatus(c) === 'pending')} title="{thread.length} comment{thread.length === 1 ? '' : 's'}"><svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3 3.5h10v7H7.5L4.5 13v-2.5H3z" /></svg>{thread.length}</span>{/if}
        {#if resp}
          <span class="tag resp" class:sent={!!resp.sent_at} title={resp.sent_at ? `Sent ${relTime(resp.sent_at)}` : 'Not sent yet'}>
            {choiceLabel(it, resp.choice, true)}{resp.note ? ' ✎' : ''}{resp.sent_at ? ' · sent' : ''}
          </span>
        {:else if asksUser(it)}
          <span class="tag {it.status}">{it.source ? STATUS_LABEL[it.status].toLowerCase() : ASK_LABEL[it.status]}</span>
        {/if}
      </span>
    </button>
    {#if open}
      <div class="more">
        {#if it.detail}<p class="detail">{it.detail}</p>{/if}
        {#if it.superseded_by}<p class="meta">Replaced by <button class="link" onclick={() => { showSuperseded = true; select(it.superseded_by ?? '', true); }}>{titleOf(it.superseded_by) ?? 'a later decision'}</button></p>{/if}
        {#if it.refs.length}
          <div class="refs">
            {#each it.refs as r}<button class="ref mono" title={r} onclick={() => openReportRef(parseRef(r).path)}>{refLabel(r)}</button>{/each}
          </div>
        {/if}
        {#if resp?.note}<p class="note-shown"><span class="who">You</span>{resp.note}</p>{/if}

        {#if it.source}
          <p class="meta">
            From subtask {#if subtaskGone(it)}<em>{it.source.title}</em> (deleted){:else}<button class="link" onclick={() => openItem(it)}>{it.source.title} ↗</button>{/if}. Answer it there.
          </p>
          {#if !writing}<div class="actions"><button class="ghost talkbtn" onclick={() => startComment(it)} title="Discuss it with this task's agent">Comment <kbd>c</kbd></button></div>{/if}
        {:else if it.kind === 'follow_up'}
          <div class="actions">
            {#if it.status === 'open'}
              <button onclick={() => startTaskFromFollowUp(it)}>Start a task <kbd>t</kbd></button>
              <button class="ghost" onclick={() => setFollowUpStatus(it, 'done')}>Mark done</button>
              <button class="ghost" onclick={() => setFollowUpStatus(it, 'dismissed')}>Dismiss <kbd>d</kbd></button>
            {:else}
              <button class="ghost" onclick={() => setFollowUpStatus(it, 'open')}>Reopen</button>
            {/if}
            {#if !writing}<button class="ghost talkbtn" onclick={() => startComment(it)}>Comment <kbd>c</kbd></button>{/if}
          </div>
        {:else}
          <div class="actions" role="group" aria-label="Your response">
            {#each CHOICES[it.kind] as c}
              {@const on = isPending(it) && resp?.choice === c}
              <button class="choice" class:on aria-pressed={on} onclick={() => choose(it, c)}>{choiceLabel(it, c)} <kbd>{CHOICE_KEY[c]}</kbd></button>
            {/each}
            {#if it.kind === 'review' && noting !== it.id}<button class="ghost addnote" onclick={() => openNote(it)}>Add a note <kbd>e</kbd></button>{/if}
            {#if !writing}<button class="ghost talkbtn" onclick={() => startComment(it)} title="Discuss it with the agent in a comment thread">Comment <kbd>c</kbd></button>{/if}
            {#if isPending(it)}<button class="ghost clear" onclick={() => respondReport(it, null)}>Clear <kbd>u</kbd></button>{/if}
          </div>
          {#if noting === it.id}
            <div class="noteedit">
              <textarea bind:this={noteEl} bind:value={note} rows="2" placeholder={it.kind === 'decision' ? 'What should change?' : 'A note for the agent'} onkeydown={(e) => noteKey(e, it)}></textarea>
              <div class="notebar">
                <span class="hint">Enter to save · Esc to cancel</span>
                <button class="primary" onclick={() => saveNote(it)}>{it.kind === 'decision' ? 'Ask for the change' : 'Save note'}</button>
              </div>
            </div>
          {/if}
        {/if}
        {#if thread.length || writing}
          <div class="thread" aria-label="Comments on this item">
            {#each thread as c (c.id)}<CommentCard {c} view={{ snapshot: 'live', latest: true }} />{/each}
            {#if writing}{#key writing}<CommentEditor label={writing.mode === 'reply' ? 'Reply' : 'Comment on this item'} flush />{/key}{/if}
          </div>
        {/if}
        <p class="when">{it.kind === 'follow_up' ? 'Noted' : 'Recorded'} {relTime(it.created_at)}{it.updated_at !== it.created_at ? ` · updated ${relTime(it.updated_at)}` : ''}</p>
      </div>
    {/if}
  </li>
{/snippet}

<div class="report" bind:this={scroller} data-scroll>
  {#if !items.length}
    <div class="empty">
      <h2>No report yet</h2>
      <p>As the agent works, it records decisions, what it did with review findings, and follow-ups here. You skim them, answer what you disagree with, and send your answers back in one message.</p>
    </div>
  {:else}
    <div class="col">
      <header class="digest">
        {#if awaiting}<span class="lead">{#if proposed}{proposed} waiting on your answer{/if}{#if proposed && awaiting > proposed} · {/if}{#if awaiting > proposed}{awaiting - proposed} to check{/if}</span>{:else}<span class="lead calm">Nothing waits on you</span>{/if}
        <span class="facts">
          {#if sec.decisions.length}<button class="fact" onclick={() => sec.decisions[0] && select(sec.decisions[0].id)}>{sec.decisions.length} decision{sec.decisions.length === 1 ? '' : 's'}</button>{/if}
          {#if sec.review.length}<button class="fact" onclick={() => sec.review[0] && select(sec.review[0].id)}>{sec.review.length} review{reviewTally.fixed ? ` · ${reviewTally.fixed} fixed` : ''}{reviewTally.declined ? ` · ${reviewTally.declined} declined` : ''}</button>{/if}
          {#if sec.followUps.length}<button class="fact" onclick={() => sec.followUps[0] && select(sec.followUps[0].id)}>{sec.followUps.length} follow-up{sec.followUps.length === 1 ? '' : 's'}</button>{/if}
        </span>
      </header>

      {#if sec.decisions.length || sec.superseded.length}
        <section aria-labelledby="r-dec">
          <h3 id="r-dec">Decisions</h3>
          <ul class="decisions">{#each sec.decisions as it (it.id)}{@render row(it)}{/each}</ul>
          {#if sec.superseded.length}
            <button class="fold" aria-expanded={showSuperseded} onclick={() => (showSuperseded = !showSuperseded)}>
              <span class="caret" class:down={showSuperseded}>›</span>{sec.superseded.length} superseded
            </button>
            {#if showSuperseded}<ul class="decisions old">{#each sec.superseded as it (it.id)}{@render row(it)}{/each}</ul>{/if}
          {/if}
        </section>
      {/if}

      {#if sec.review.length}
        <section aria-labelledby="r-rev">
          <h3 id="r-rev">Review</h3>
          <ul>{#each sec.review as it (it.id)}{@render row(it)}{/each}</ul>
        </section>
      {/if}

      {#if sec.followUps.length || sec.closed.length}
        <section aria-labelledby="r-fu">
          <h3 id="r-fu">Follow-ups</h3>
          <ul>{#each sec.followUps as it (it.id)}{@render row(it)}{/each}</ul>
          {#if !sec.followUps.length}<p class="none">None open.</p>{/if}
          {#if sec.closed.length}
            <button class="fold" aria-expanded={showClosed} onclick={() => (showClosed = !showClosed)}>
              <span class="caret" class:down={showClosed}>›</span>{sec.closed.length} done or dismissed
            </button>
            {#if showClosed}<ul class="old">{#each sec.closed as it (it.id)}{@render row(it)}{/each}</ul>{/if}
          {/if}
        </section>
      {/if}

      <p class="keys">{#each keyHints(byId(selected), pending > 0 || pendingComments(task.id).length > 0) as h, i}{#if i} · {/if}{#each h.keys as k}<kbd>{k}</kbd>{/each} {h.label}{/each}</p>
    </div>
  {/if}
</div>

{#if pending}
  <div class="sendbar" role="region" aria-label="Pending responses">
    <span>{pending} {pending === 1 ? 'response' : 'responses'} ready for the agent</span>
    <button class="primary" disabled={sending} onclick={send}>{sending ? 'Sending…' : 'Send'} <kbd>ctrl ↵</kbd></button>
  </div>
{/if}

<style>
  .report { flex: 1; min-height: 0; overflow-y: auto; }
  .col { max-width: 46rem; margin: 0 auto; padding: var(--sp-5) var(--sp-5) var(--sp-6); }

  .digest { display: flex; flex-wrap: wrap; align-items: baseline; gap: var(--sp-2) var(--sp-4); padding-bottom: var(--sp-4); margin-bottom: var(--sp-2); border-bottom: 1px solid var(--border); }
  .lead { font-size: var(--fs-lg); font-weight: 600; color: var(--warn); letter-spacing: -0.01em; }
  .lead.calm { color: var(--fg-title); font-weight: 550; }
  .facts { display: flex; gap: var(--sp-1); flex-wrap: wrap; margin-left: auto; }
  .fact { border: 0; background: transparent; color: var(--fg-dim); font: inherit; font-size: var(--fs-sm); padding: 2px 8px; border-radius: var(--r-pill); cursor: pointer; font-variant-numeric: tabular-nums; }
  .fact:hover { color: var(--fg-title); background: var(--ctl); }

  section { margin-top: var(--sp-5); }
  h3 { margin: 0 0 var(--sp-2); padding-left: 10px; font-size: var(--fs-xs); font-weight: 600; letter-spacing: 0.09em; text-transform: uppercase; color: var(--fg-faint); }
  ul { list-style: none; margin: 0; padding: 0; }

  .item { position: relative; border-radius: var(--r); }
  .item + .item { margin-top: 1px; }
  .item::before { content: ''; position: absolute; left: 0; top: 7px; bottom: 7px; width: 2px; border-radius: 2px; background: transparent; transition: background 120ms; }
  .item.sel::before { background: var(--accent); }
  .item.sel { background: color-mix(in srgb, var(--accent) 6%, transparent); }
  .item.open { background: var(--bg-elev); }
  .item.awaits::before { background: var(--warn); }
  .item.awaits.sel::before { background: var(--accent); }

  .line { width: 100%; display: flex; align-items: flex-start; gap: 10px; padding: 8px 10px 8px 12px; border: 0; background: transparent; color: inherit; font: inherit; text-align: left; cursor: pointer; border-radius: var(--r); }
  .line:hover { background: var(--ctl); }
  .open .line:hover { background: transparent; }
  .title { flex: 1; min-width: 0; font-size: var(--fs-base); line-height: 1.45; color: var(--fg); overflow-wrap: anywhere; }
  .decisions .title { color: var(--fg-title); font-weight: 520; }
  .s-fixed .title, .s-declined .title, .s-done .title, .s-dismissed .title { color: var(--fg-dim); }
  .s-superseded .title { color: var(--fg-faint); text-decoration: line-through; text-decoration-color: color-mix(in srgb, var(--fg-faint) 60%, transparent); }
  .tail { flex: none; display: flex; align-items: center; gap: 6px; margin-top: 1px; }

  .tag { font-size: var(--fs-xs); line-height: 18px; padding: 0 7px; border-radius: var(--r-pill); white-space: nowrap; color: var(--fg-dim); background: var(--ctl); }
  .tag.imp { color: var(--err); background: var(--err-soft); }
  .tag.proposed { color: var(--warn); background: var(--warn-soft); }
  .tag.assumed { color: var(--accent); background: var(--accent-soft); }
  .tag.src { color: var(--merged); background: var(--merged-soft); max-width: 14rem; overflow: hidden; text-overflow: ellipsis; }
  .tag.resp { color: var(--accent); background: var(--accent-soft); font-weight: 550; }
  .tag.talk { display: inline-flex; align-items: center; gap: 3px; }
  .tag.talk svg { width: 11px; height: 11px; fill: none; stroke: currentColor; stroke-width: 1.4; stroke-linejoin: round; }
  .tag.talk.pend { color: var(--warn); background: var(--warn-soft); }
  .thread { margin-top: var(--sp-3); }
  .talkbtn { color: var(--fg-dim); }
  .tag.resp.sent { color: var(--fg-faint); background: transparent; font-weight: 400; }

  /* Status marks: a quiet glyph per state, color only where it carries meaning. */
  .mark { flex: none; width: 16px; height: 16px; margin-top: 2px; border-radius: 50%; display: grid; place-items: center; border: 1.5px solid var(--border-strong); }
  .mark svg { width: 12px; height: 12px; fill: none; stroke: currentColor; stroke-width: 2; stroke-linecap: round; stroke-linejoin: round; }
  .mark.fixed, .mark.done { border-color: transparent; background: var(--ok-soft); color: var(--ok); }
  .mark.declined, .mark.dismissed { border-color: transparent; background: var(--ctl); color: var(--fg-faint); }
  /* Proposed: a dashed empty ring (not done). Assumed: done, with a dot asking for a look. */
  .mark.proposed { border-color: var(--warn); border-style: dashed; }
  .mark.assumed { border-color: var(--accent); }
  .mark.assumed::after { content: ''; width: 6px; height: 6px; border-radius: 50%; background: var(--accent); }
  .mark.decision { border-radius: 4px; transform: rotate(45deg) scale(0.78); }
  .mark.decision svg { transform: rotate(-45deg); }
  .mark.decision.settled { border-color: var(--accent); background: var(--accent); }
  .mark.decision.superseded { border-color: var(--border-strong); color: var(--fg-faint); }
  .mark.follow_up.open { border-radius: 4px; border-color: var(--cyan); }
  .mark.important.fixed { background: color-mix(in srgb, var(--ok) 22%, transparent); }

  .more { padding: 0 var(--sp-4) var(--sp-3) 38px; }
  .detail { margin: 0 0 var(--sp-3); max-width: 62ch; font-size: var(--fs-base); line-height: var(--lh-read); color: var(--fg); }
  .meta { margin: 0 0 var(--sp-3); font-size: var(--fs-sm); color: var(--fg-dim); }
  .link { border: 0; background: none; padding: 0; font: inherit; color: var(--accent); cursor: pointer; }
  .link:hover { text-decoration: underline; }
  .refs { display: flex; flex-wrap: wrap; gap: 6px; margin-bottom: var(--sp-3); }
  .ref { border: 1px solid var(--border); background: var(--bg-sunk); color: var(--fg-dim); font-size: var(--fs-xs); padding: 2px 8px; border-radius: var(--r-sm); cursor: pointer; }
  .ref:hover { color: var(--accent); border-color: color-mix(in srgb, var(--accent) 45%, var(--border)); }
  .note-shown { margin: 0 0 var(--sp-3); padding: 6px 10px; border-left: 2px solid var(--accent); background: var(--bg-sunk); border-radius: 0 var(--r-sm) var(--r-sm) 0; font-size: var(--fs-sm); color: var(--fg); }
  .note-shown .who { margin-right: 8px; font-size: var(--fs-xs); text-transform: uppercase; letter-spacing: 0.06em; color: var(--fg-faint); }

  .actions { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
  .actions button { font-size: var(--fs-sm); }
  .choice.on { color: var(--accent-fg); background: var(--accent); border-color: var(--accent); }
  .choice.on kbd { background: color-mix(in srgb, var(--accent-fg) 18%, transparent); color: inherit; }
  .addnote, .clear { color: var(--fg-dim); }
  .clear { margin-left: auto; }
  .noteedit { margin-top: var(--sp-3); }
  .noteedit textarea { width: 100%; box-sizing: border-box; resize: vertical; min-height: 56px; font: inherit; font-size: var(--fs-sm); line-height: 1.5; }
  .notebar { display: flex; align-items: center; justify-content: space-between; margin-top: 6px; }
  .hint { font-size: var(--fs-xs); color: var(--fg-faint); }
  .when { margin: var(--sp-3) 0 0; font-size: var(--fs-xs); color: var(--fg-faint); }

  .fold { display: inline-flex; align-items: center; gap: 6px; margin: 6px 0 0 4px; border: 0; background: none; color: var(--fg-faint); font: inherit; font-size: var(--fs-sm); padding: 4px 8px; border-radius: var(--r-sm); cursor: pointer; }
  .fold:hover { color: var(--fg); background: var(--ctl); }
  .caret { display: inline-block; transition: transform 120ms; }
  .caret.down { transform: rotate(90deg); }
  .old { margin-top: 2px; }
  .none { margin: 0; padding: 4px 12px; font-size: var(--fs-sm); color: var(--fg-faint); }

  .keys { margin: var(--sp-6) 0 0; text-align: center; font-size: var(--fs-xs); color: var(--fg-faint); }
  .keys kbd { margin: 0 1px; }

  .empty { max-width: 30rem; margin: 18vh auto 0; padding: 0 var(--sp-5); text-align: center; }
  .empty h2 { margin: 0 0 var(--sp-2); font-size: var(--fs-md); font-weight: 600; color: var(--fg-title); }
  .empty p { margin: 0; font-size: var(--fs-sm); line-height: var(--lh-read); color: var(--fg-dim); }

  .sendbar { flex: none; display: flex; align-items: center; justify-content: space-between; gap: var(--sp-3); padding: var(--sp-2) var(--sp-4); border-top: 1px solid var(--border); background: var(--bg-panel); font-size: var(--fs-sm); color: var(--fg); }

  @media (max-width: 800px) {
    .col { padding: var(--sp-4) var(--sp-3) var(--sp-6); }
    .facts { margin-left: -8px; gap: 0; }
    .fact { min-height: 0; padding: 2px 8px; }
    .line { padding: 11px 10px 11px 12px; }
    .more { padding-left: 14px; }
    .keys { display: none; }
  }
  @media (prefers-reduced-motion: reduce) { .caret, .item::before { transition: none; } }
</style>
