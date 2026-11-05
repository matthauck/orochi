<script lang="ts">
  import { cyclePrSort, items, openDraft, openPr, openTask, sections, setListMode, setShowSnoozed, store, toggleShowArchived, toggleShowDone, ui } from '../lib/app.svelte';
  import { relTime } from '../lib/format';
  import { PR_SORT_LABEL, parseFilter, type ListMode } from '../lib/lists';
  import { prKey } from '../lib/reduce';
  import { isSnoozed } from '../lib/snooze';
  import PrTags from './PrTags.svelte';
  import ReasonChips from './ReasonChips.svelte';
  import StateBadge from './StateBadge.svelte';

  const modes: Array<[ListMode, string]> = [['inbox', 'Inbox'], ['prs', 'PRs'], ['tasks', 'Tasks'], ['board', 'Board'], ['tree', 'Tree'], ['ignoring', 'Ignoring'], ['drafts', 'Drafts']];
  // Tab badges: what needs me (inbox, not snoozed), open PRs, pending drafts.
  const counts = $derived.by(() => {
    const open = Object.values(store.prs).filter((p) => p.state === 'open' && !(p.snoozed || isSnoozed(p, ui.now)));
    return {
      inbox: store.inbox.filter((i) => !i.snoozed_until).length,
      prs: open.length,
      drafts: Object.values(store.drafts).filter((d) => d.status === 'pending' || d.status === 'approving').length,
    } as Partial<Record<ListMode, number>>;
  });
  const filtering = $derived(!!ui.filter.trim());
  const hasTerms = $derived(parseFilter(ui.filter).terms.length > 0);
  const prMode = $derived(ui.listMode === 'inbox' || ui.listMode === 'prs');
  const secs = $derived(sections());
  const flat = $derived(items());
  // Clamp the cursor if the list shrinks.
  $effect(() => {
    if (ui.cursor >= flat.length) ui.cursor = Math.max(0, flat.length - 1);
  });
  const kindLabel: Record<string, string> = {
    permission: 'permission', turn_finished: 'finished', error: 'error', draft: 'draft',
    pr_activity: 'PR', review_request: 'review', watching: 'watching',
  };
  const reasonLabel: Record<string, string> = {
    changes_requested: 'changes requested', ci_failed: 'CI failed', approved: 'approved', activity: 'new activity',
    review_requested: 'review requested', new_activity: 'new activity',
  };
  const open = (idx: number, it: (typeof flat)[number]) => {
    ui.cursor = idx;
    if (it.draftId) openDraft(it.draftId);
    else if (it.pr) openPr(it.pr);
    else if (it.taskId) openTask(it.taskId);
  };
  const ageOf = (ts: string | null) => (ui.now ? relTime(ts, ui.now) : '');
</script>

<div class="panel">
  <div class="modes" role="tablist">
    {#each modes as [m, label]}
      <button class="ghost" class:active={ui.listMode === m} role="tab" aria-selected={ui.listMode === m} onclick={() => setListMode(m)}>{label}{#if counts[m]}<span class="cnt">{counts[m]}</span>{/if}</button>
    {/each}
    {#if prMode}
      <label class="done-toggle" title="Show snoozed PRs and tasks, and PRs by muted authors"><input type="checkbox" checked={ui.showSnoozed} onchange={() => setShowSnoozed(!ui.showSnoozed)} /> snoozed &amp; muted</label>
    {:else}
      <label class="done-toggle" title="Include done tasks in the list"><input type="checkbox" checked={ui.showDone} onchange={toggleShowDone} /> done</label>
      <label class="done-toggle" title="Include archived tasks in the list (g a)"><input type="checkbox" checked={ui.showArchived} onchange={toggleShowArchived} /> archived</label>
    {/if}
  </div>
  <div class="filter">
    <input type="text" data-filter placeholder={prMode ? 'Filter  (/)  e.g. is:failing author:bob' : 'Filter  (/)'} bind:value={ui.filter}
      title={prMode ? 'Free text, plus: is:failing|passing|pending|approved|changes|draft|unseen|new|ready|conflicts|review|mine|snoozed|muted, author:, repo:, label:, role:. Prefix with - to negate.' : ''}
      onkeydown={(e) => { if (e.key === 'Escape') { ui.filter = ''; (e.target as HTMLElement).blur(); } if (e.key === 'Enter') (e.target as HTMLElement).blur(); }} />
    {#if prMode}
      <button class="ghost sort" onclick={cyclePrSort} title="Cycle PR order (S)">↕ {PR_SORT_LABEL[ui.prSort]}</button>
    {/if}
  </div>

  <div class="scroll">
    {#if flat.length === 0}
      <div class="empty">
        {#if filtering}
          No matches for <strong>{ui.filter.trim()}</strong>.{#if prMode && !hasTerms} Try <code>is:failing</code>, <code>author:name</code> or <code>label:bug</code>.{/if}
          <button class="link" onclick={() => (ui.filter = '')}>Clear filter</button>
        {:else if ui.listMode === 'inbox'}
          <strong>Inbox zero.</strong> Nothing needs you right now.
          <div class="hint">Review requests, feedback on your PRs, failing CI and agents waiting on you land here. <kbd>space o</kbd> lists every open PR.</div>
        {:else if ui.listMode === 'prs'}
          No open pull requests mirrored yet.
          <div class="hint">{store.forge.length ? 'Poll the forge from the palette ("Poll forges now").' : 'No forge is configured, see the README.'}</div>
        {:else if ui.listMode === 'ignoring'}Nothing ignored. Every review request has been opened.
        {:else if ui.listMode === 'drafts'}No drafts. Agents and rules propose replies, reviews and pushes here for your approval.
        {:else}No tasks. Press <kbd>n</kbd> to start one.{/if}
      </div>
    {/if}
    {#each secs as s (s.id)}
      {@const unseenN = s.items.filter((i) => i.prView?.unseen && !i.draftId).length}
      <div class="sec"><span>{s.label}</span><span class="count">{#if unseenN && prMode}<span class="un" title="{unseenN} unseen">{unseenN} new · </span>{/if}{s.items.length}</span></div>
      {#each s.items as it (it.key)}
        {@const idx = flat.indexOf(it)}
        {@const t = it.draftId ? null : it.task}
        {@const p = it.draftId ? null : it.prView}
        {@const ib = it.inbox}
        {@const dr = it.draft}
        <button class="row" class:cursor={ui.cursor === idx && ui.focus === 'list'}
          class:open={(it.draftId && it.draftId === ui.draftId) || (!it.draftId && it.taskId && it.taskId === ui.taskId) || (it.pr && ui.prRef && prKey(it.pr) === prKey(ui.prRef))}
          data-cursor={ui.cursor === idx} disabled={!it.taskId && !it.pr && !it.draftId}
          onclick={() => open(idx, it)}>
          <div class="l1">
            <span class="title" class:unseen={p?.unseen}>{#if p?.unseen}<span class="dot" title="unseen activity"></span>{/if}{dr ? dr.title : (t?.title ?? ib?.title)}</span>
            <span class="wait" title={it.since ?? ''}>{ageOf(it.since)}</span>
          </div>
          <div class="l2">
            {#if dr}
              <span class="meta">{dr.kind.replace('_', ' ')} · from {dr.source}{dr.rule ? ` (${dr.rule})` : ''}{#if dr.pr} · {dr.pr.owner}/{dr.pr.repo}#{dr.pr.number}{/if}</span>
            {:else if ib?.draft_id}
              <span class="meta">{ib.reason?.replace('_', ' ')} draft{#if ib.pr} · {ib.pr.owner}/{ib.pr.repo}#{ib.pr.number}{/if}</span>
            {:else if t}
              <span class="meta">{t.repo_name}{t.branch ? ` · ${t.branch}` : ''}{t.pr_number ? ` · #${t.pr_number}` : ''}</span>
            {:else if it.pr}
              <span class="meta">{it.pr.owner}/{it.pr.repo}#{it.pr.number}{#if ib?.author} · @{ib.author}{/if}{#if p?.signals && (p.signals.additions || p.signals.deletions)} · <span class="plus">+{p.signals.additions}</span> <span class="minus">−{p.signals.deletions}</span>{/if}</span>
              <PrTags tags={ib?.author_tags} />
            {/if}
          </div>
          <div class="l3">
            {#if dr}<span class="kind st-{dr.status}">{dr.status}</span>{#if dr.error}<span class="reason r-ci_failed" title={dr.error}>last attempt failed</span>{/if}
            {:else if t && !ib?.draft_id}{#if t.done_at}<span class="donechip">{t.archived_at ? "archived" : "done"}</span>{:else}<StateBadge state={t.agent_state} turn={t.turn} />{/if}{/if}
            {#if p?.signals?.reasons.length}
              <ReasonChips pr={p} max={3} />
            {:else if ib?.reason && !ib.draft_id}<span class="reason r-{ib.reason}">{reasonLabel[ib.reason] ?? ib.reason}</span>
            {:else if ib && !ib.draft_id && ui.listMode === 'inbox'}<span class="kind">{kindLabel[ib.kind]}</span>{/if}
            {#if p?.draft}<span class="kind">draft</span>{/if}
            {#if p && !p.signals && p.ci_state !== 'none'}<span class="kind ci-{p.ci_state}">CI {p.ci_state}</span>{/if}
            {#if p && (p.snoozed || isSnoozed(p, ui.now)) && p.snoozed_until}<span class="kind" title={p.snoozed_until}>snoozed {p.snooze_until_activity ? 'until activity' : 'for ' + relTime(new Date(ui.now).toISOString(), Date.parse(p.snoozed_until))}</span>
            {:else if p && (p.snoozed || isSnoozed(p, ui.now))}<span class="kind">snoozed until activity</span>{/if}
            {#if p?.author_tags.includes('mute') && ui.listMode === 'prs'}<span class="kind">muted author</span>{/if}
            {#if p && p.state === 'open' && ui.listMode === 'prs' && p.my_role === 'reviewer' && !p.review_requested}<span class="kind">reviewed</span>{/if}
            {#if t && t.pending_permissions > 0}<span class="perm">{t.pending_permissions} pending</span>{/if}
            {#if t && t.turn_count > 0}<span class="turns">{t.turn_count} turn{t.turn_count === 1 ? '' : 's'}</span>{/if}
          </div>
        </button>
      {/each}
    {/each}
  </div>
</div>

<style>
  .panel { display: flex; flex-direction: column; height: 100%; min-height: 0; }
  .modes { display: flex; flex-wrap: wrap; gap: 2px; padding: 6px 8px 0; }
  .modes button { padding: 2px 8px; color: var(--fg-dim); border-radius: 5px; }
  .modes button.active { background: var(--bg-sel); color: var(--fg); font-weight: 600; }
  .done-toggle { margin-left: auto; display: inline-flex; align-items: center; gap: 4px; font-size: 11.5px; color: var(--fg-dim); cursor: pointer; }
  .donechip { font-size: 10.5px; color: var(--fg-faint); border: 1px solid var(--border); border-radius: 8px; padding: 0 6px; }
  .modes { align-items: center; }
  .filter { padding: 6px 8px; }
  .filter input { width: 100%; }
  .scroll { flex: 1; overflow-y: auto; padding-bottom: 12px; }
  .sec {
    display: flex; justify-content: space-between;
    padding: 10px 12px 4px; font-size: 11px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--fg-faint);
  }
  .row {
    display: block; width: 100%; text-align: left;
    background: transparent; border: 0; border-left: 2px solid transparent; border-radius: 0;
    padding: 6px 12px 7px 10px; cursor: pointer; color: inherit;
  }
  .row:hover { background: var(--bg-hover); }
  .row.open { background: var(--bg-sel); }
  .row.cursor { border-left-color: var(--accent); background: var(--bg-hover); }
  .cnt { margin-left: 5px; font-size: 10.5px; color: var(--fg-faint); font-variant-numeric: tabular-nums; }
  .sort { font-size: 11px; color: var(--fg-dim); white-space: nowrap; padding: 2px 6px; }
  .filter { display: flex; gap: 4px; align-items: center; }
  .filter input { flex: 1; min-width: 0; }
  .title.unseen { font-weight: 650; }
  .plus { color: var(--ok); } .minus { color: var(--err); }
  .un { color: var(--accent); }
  .empty .hint { margin-top: 8px; font-size: 12px; color: var(--fg-faint); }
  .empty code { background: var(--bg-sunk); padding: 0 4px; border-radius: 3px; }
  .link { background: none; border: 0; color: var(--accent); text-decoration: underline; cursor: pointer; padding: 0 4px; font: inherit; }
  .row.open.cursor { background: var(--bg-sel); }
  .row:disabled { opacity: 0.7; cursor: default; }
  .l1 { display: flex; justify-content: space-between; gap: 8px; }
  .title { font-weight: 550; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .wait { color: var(--fg-faint); font-size: 11px; white-space: nowrap; font-variant-numeric: tabular-nums; }
  .l2 { color: var(--fg-dim); font-size: 11.5px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .l3 { display: flex; gap: 5px; align-items: center; margin-top: 3px; flex-wrap: wrap; }
  .kind, .turns { font-size: 10.5px; color: var(--fg-faint); }
  .perm { font-size: 10.5px; color: var(--warn); }
  .dot { display: inline-block; width: 6px; height: 6px; border-radius: 50%; background: var(--accent); margin-right: 6px; vertical-align: middle; }
  .reason { font-size: 10.5px; color: var(--warn); }
  .r-changes_requested, .r-ci_failed { color: var(--err); }
  .r-approved { color: var(--ok); }
  .st-pending { color: var(--warn); } .st-approved { color: var(--ok); }
  .ci-failure { color: var(--err); } .ci-success { color: var(--ok); }
  .l2 { display: flex; gap: 6px; align-items: center; }
  .empty { padding: 24px 16px; color: var(--fg-faint); }
</style>
