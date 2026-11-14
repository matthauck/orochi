<script lang="ts">
  import { keyHint } from '../lib/commands';
  import {
    loadPr, openOrStartPrTask, openSnoozePicker, openTask, refreshPr, requestDeclineReview, requestRemoveTeamRequest, setPrSeen, startPrTask, store, tagsOf, toggleTag, ui,
  } from '../lib/app.svelte';
  import { activePrTask, prTaskLabel, tasksForPr } from '../lib/prtasks';
  import OverflowMenu, { type MenuItem } from './OverflowMenu.svelte';
  import { prStatLine, taskHeadStatus } from '../lib/headmeta';
  import { relTime, renderMarkdown, safeHref } from '../lib/format';
  import { prKey } from '../lib/reduce';
  import { isSnoozed } from '../lib/snooze';
  import { reviewRequestActions } from '../lib/reviewrequest';
  import type { PrCheckItem, PrRef, PrReviewState, PrThread } from '../lib/types';
  import PrFiles from './PrFiles.svelte';
  import PrTags from './PrTags.svelte';
  import ReasonChips from './ReasonChips.svelte';

  /** `embedded`: shown inside a task's PR tab; hides what starts or opens other tasks. */
  let { ref, embedded = false }: { ref: PrRef; embedded?: boolean } = $props();

  const key = $derived(prKey(ref));
  const view = $derived(store.prs[key] ?? null);
  const full = $derived(store.prDetail[key] ?? null);
  const d = $derived(full?.detail ?? null);
  const sig = $derived(view?.signals ?? null);
  const snoozed = $derived(!!view && (view.snoozed || isSnoozed(view, ui.now)));
  const mine = $derived(view?.my_role === 'author');
  const rrActions = $derived(reviewRequestActions(view));
  let busy = $state(false);
  /** Review / work sessions started from this PR (unfinished first). */
  const sessions = $derived(tasksForPr(view, store.tasks));
  const openReview = $derived(activePrTask(view, store.tasks, 'review'));
  const openWork = $derived(activePrTask(view, store.tasks, 'work'));
  /** Height of the sticky tab bar, so diff file headers stick just below it. */
  let tabsH = $state(0);
  let showPassed = $state(false);
  let showAllComments = $state(false);
  let showDesc = $state(false);

  /** Comments newer than this are marked "new": my last_seen from before opening the PR marked it seen. */
  const since = $derived(ui.prSeenBefore[key] ?? null);
  const isNew = (at: string | null | undefined, by: string) =>
    !!since && !!at && at > since && by.toLowerCase() !== (store.forge[0]?.me ?? '').toLowerCase();

  // Load + mark seen when the PR is opened; refetch when the poller reports changes.
  let lastKey = '';
  $effect(() => {
    const k = key;
    if (k !== lastKey) {
      lastKey = k;
      showPassed = false;
      showAllComments = false;
      showDesc = false;
      void loadPr(ref, true);
    }
  });
  let lastSig = '';
  $effect(() => {
    const v = view;
    const s = v ? `${v.last_activity}|${v.head_sha}|${v.ci_state}|${v.review_state}|${v.state}` : '';
    if (lastSig && s && s !== lastSig) void loadPr(ref, false);
    lastSig = s;
  });

  const reviewLabel: Record<PrReviewState, string> = {
    approved: 'approved', changes_requested: 'changes requested', commented: 'commented', dismissed: 'dismissed', pending: 'pending',
  };

  /** Open the running session of `kind`, else start one; `fresh` always starts another. */
  /** The kind being started right now (the POST is in flight). */
  let startingKind = $state<'review' | 'work' | null>(null);
  async function start(kind: 'review' | 'work', fresh = false) {
    busy = true;
    if (fresh || !(kind === 'review' ? openReview : openWork)) startingKind = kind;
    await (fresh ? startPrTask(ref, kind) : openOrStartPrTask(ref, kind));
    startingKind = null;
    busy = false;
  }
  const label = (kind: 'review' | 'work') => prTaskLabel(kind, kind === 'review' ? openReview : openWork, startingKind === kind, mine);
  async function refresh() {
    busy = true;
    await refreshPr(ref);
    busy = false;
  }
  const noRepo = $derived(!!view && view.repo_id === null);
  const tip = $derived(noRepo ? 'Register this repo first (no registered repo matches owner/repo)' : '');

  const author = $derived(view?.author ?? d?.author ?? '');
  const authorTags = $derived(tagsOf(author));

  const statLine = $derived(prStatLine(d));
  const menuItems = $derived.by((): MenuItem[] => {
    const out: MenuItem[] = [];
    if (view?.html_url) out.push({ label: `Open on ${ref.forge === 'github' ? 'GitHub' : ref.forge} ↗`, hint: keyHint('pr.forge'), run: () => { window.open(view.html_url, '_blank', 'noopener'); } });
    if (!embedded && !mine && openReview) out.push({ label: 'Start another review', disabled: busy || noRepo, title: tip, run: () => void start('review', true) });
    // Pushing to someone else's branch is rare: no primary button for it, just this.
    if (!embedded && !mine && !openWork) out.push({ label: 'Start a work task on their branch', disabled: busy || noRepo, title: tip || 'Work task on the PR branch (commits to the author\'s branch)', run: () => void start('work') });
    out.push({ label: 'Snooze…', hint: keyHint('task.snooze'), run: openSnoozePicker });
    out.push({ label: view?.unseen ? 'Mark seen' : 'Mark unread', hint: keyHint('pr.toggleSeen'), run: () => { if (view) void setPrSeen(ref, !!view.unseen); } });
    if (rrActions.decline) out.push({ label: 'Decline review', title: 'Remove me from the requested reviewers on GitHub', run: () => requestDeclineReview(ref) });
    for (const t of rrActions.teams) out.push({ label: `Remove team/${t}`, title: `Remove team/${t} from the requested reviewers: it leaves your teammates' inboxes too`, run: () => requestRemoveTeamRequest(ref, t) });
    out.push({ label: 'Refresh', disabled: busy, title: 'Re-fetch just this PR from the forge', run: () => void refresh() });
    if (author) {
      out.push({ label: `${authorTags.includes('watch') ? 'Unwatch' : 'Watch'} @${author}`, title: 'Watch this author: their PRs show up in the inbox (*)', run: () => void toggleTag(author, 'watch') });
      out.push({ label: `${authorTags.includes('mute') ? 'Unmute' : 'Mute'} @${author}`, run: () => void toggleTag(author, 'mute') });
    }
    return out;
  });

  const mergeChip = $derived.by((): { text: string; tone: string } | null => {
    if (!d || d.state !== 'open') return null;
    switch (d.mergeable_state) {
      case 'clean': return { text: 'mergeable', tone: 'ok' };
      case 'has_hooks': case 'unstable': return { text: 'mergeable (checks not green)', tone: 'warn' };
      case 'dirty': return { text: 'merge conflicts', tone: 'err' };
      case 'blocked': return { text: 'merge blocked', tone: 'warn' };
      case 'behind': return { text: 'behind base', tone: 'warn' };
      case 'draft': return { text: 'draft', tone: '' };
      default: return d.mergeable === false ? { text: 'merge conflicts', tone: 'err' } : { text: 'checking mergeability…', tone: '' };
    }
  });

  // Reviewers: latest decisive state of each, then those still requested.
  const reviewers = $derived.by(() => {
    if (!d) return [] as Array<{ who: string; state: 'approved' | 'changes_requested' | 'requested' | 'commented' }>;
    const latest = new Map<string, { who: string; state: PrReviewState }>();
    for (const r of [...d.reviews].sort((a, b) => a.id - b.id)) {
      const k = r.author.toLowerCase();
      if (r.state === 'approved' || r.state === 'changes_requested') latest.set(k, { who: r.author, state: r.state });
      else if (r.state === 'dismissed') latest.delete(k);
      else if (r.state === 'commented' && !latest.has(k)) latest.set(k, { who: r.author, state: 'commented' });
    }
    type RState = 'approved' | 'changes_requested' | 'requested' | 'commented';
    const out = new Map<string, { who: string; state: RState }>();
    for (const [k, x] of latest) out.set(k, { who: x.who, state: x.state as RState });
    // A re-requested review replaces an earlier comment-only one (one row per person).
    for (const who of d.requested_reviewers) {
      const k = who.toLowerCase();
      if (!out.has(k) || out.get(k)!.state === 'commented') out.set(k, { who, state: 'requested' });
    }
    return [...out.values()];
  });

  const checkItems = $derived<PrCheckItem[]>(d?.checks.items ?? []);
  const shownChecks = $derived(showPassed ? checkItems : checkItems.filter((c) => c.status === 'failed' || c.status === 'pending'));
  const hiddenChecks = $derived(checkItems.length - checkItems.filter((c) => c.status === 'failed' || c.status === 'pending').length);

  const openThreads = $derived((d?.threads ?? []).filter((t) => !t.is_resolved));
  const resolvedThreads = $derived((d?.threads ?? []).filter((t) => t.is_resolved));
  const comments = $derived(d?.comments ?? []);
  const visibleComments = $derived(showAllComments || comments.length <= 6 ? comments : comments.slice(-5));
  const threadHasNew = (t: PrThread) => t.comments.some((c) => isNew(c.created_at, c.author));


  function viewInDiff(path: string) {
    ui.prTab = 'files';
    queueMicrotask(() => setTimeout(() => document.querySelector(`[data-file="${CSS.escape(path)}"]`)?.scrollIntoView({ block: 'start' }), 350));
  }
  const checkIcon: Record<PrCheckItem['status'], string> = { failed: '✗', pending: '◔', passed: '✓', skipped: '–' };
</script>

{#snippet commentBlock(who: string, at: string | null, body: string, flagged: boolean)}
  <div class="cm" class:newc={flagged}>
    <div class="ch"><strong>@{who}</strong> <span class="dim">{at ? relTime(at, ui.now) + ' ago' : ''}</span>{#if flagged}<span class="newtag">new</span>{/if}</div>
    <div class="md">{@html renderMarkdown(body)}</div>
  </div>
{/snippet}

{#if !view && !d}
  <div class="state">Loading pull request…</div>
{:else}
  <div class="pr" data-scroll style:--diff-sticky-top={tabsH ? `calc(${tabsH}px - var(--sp-4))` : undefined} style:--pr-sticky={tabsH ? `calc(${tabsH}px - var(--sp-4))` : undefined}>
    <header>
      <div class="t1">
        <span class="badge st-{view?.state ?? d?.state}">{view?.state ?? d?.state}</span>
        {#if view?.draft}<span class="badge">draft</span>{/if}
        <h2>{view?.title ?? d?.title}</h2>
      </div>
      <div class="meta">
        {#if safeHref(view?.html_url)}<a class="mono ref" href={safeHref(view?.html_url)} target="_blank" rel="noopener noreferrer" title="Open on the forge ({keyHint('pr.forge')})">{ref.owner}/{ref.repo}#{ref.number}</a>{:else}<span class="mono">{ref.owner}/{ref.repo}#{ref.number}</span>{/if}
        <span><strong>@{author}</strong> <PrTags tags={view?.author_tags} /></span>
        {#if view}<span class="mono" title="base ← head">{view.base_ref} ← {view.head_ref}</span>{/if}
        {#if view}<span title={view.last_activity}>updated {relTime(view.last_activity, ui.now)} ago</span>{/if}
        {#if statLine}<span class="mono">{statLine}</span>{/if}
        {#if mergeChip}<span class="mstate {mergeChip.tone}">{mergeChip.text}</span>{/if}
        {#if snoozed}<span class="mstate warn">snoozed</span>{/if}
        {#if view}<span class="role" title="Your role on this PR">you: {view.my_role}</span>{/if}
      </div>
      {#if view}
        <div class="why"><ReasonChips pr={view} max={8} size="md" />
          {#each sig?.labels ?? [] as l}<span class="label">{l}</span>{/each}
        </div>
      {/if}
      <div class="actions">
        {#if embedded}
          <!-- the task this PR belongs to is already open: no review / work launchers here -->
        {:else if mine}
          {#if openWork}
            <button class="primary" onclick={() => start('work')} title="Open the running work session on this PR">Open work session {#if keyHint('pr.address')}<kbd>{keyHint('pr.address')}</kbd>{/if}</button>
          {:else}
            <button class="primary" disabled={busy || noRepo} title={tip || 'Work task on the PR branch with the open feedback in the prompt'} onclick={() => start('work')}>{label('work')} {#if keyHint('pr.address')}<kbd>{keyHint('pr.address')}</kbd>{/if}</button>
          {/if}
          <button disabled={busy || noRepo} title={openReview ? 'Open the running self-review' : tip} onclick={() => start('review')}>{label('review')}</button>
        {:else}
          <button class="primary" disabled={busy || noRepo} title={openReview ? 'Open the running review session on this PR' : tip || 'Read-only review task; findings stay in the task'} onclick={() => start('review')}>{label('review')} {#if keyHint('pr.review')}<kbd>{keyHint('pr.review')}</kbd>{/if}</button>
          {#if openWork}<button disabled={busy} title="Open the running work session" onclick={() => start('work')}>{label('work')}</button>{/if}
        {/if}
        <OverflowMenu items={menuItems} label="More actions for this PR" />
      </div>
      {#if sessions.length && !embedded}
        <ul class="sessions" aria-label="Sessions on this PR">
          {#each sessions as t (t.id)}
            {@const hs = taskHeadStatus(t)}
            <li>
              <button class="sess" class:done={!!t.done_at} onclick={() => openTask(t.id)} title="Open this session">
                <span class="kind k-{t.kind}">{t.kind === 'review' ? 'Review session' : 'Work session'}:</span>
                <span class="stitle">{t.title}</span>
                {#if hs}<span class="stat"><i class="dot d-{hs.dot}" class:live={hs.live} aria-hidden="true"></i>{hs.label}</span>{/if}
                <span class="dim age">{relTime(t.created_at, ui.now)}</span>
                <span class="go" aria-hidden="true">→</span>
              </button>
            </li>
          {/each}
        </ul>
      {/if}
    </header>

    <div class="tabs" role="tablist" bind:offsetHeight={tabsH}>
      <button class="ghost" role="tab" aria-selected={ui.prTab === 'overview'} class:on={ui.prTab === 'overview'} onclick={() => (ui.prTab = 'overview')}>Overview{#if !embedded} <kbd>1</kbd>{/if}</button>
      <button class="ghost" role="tab" aria-selected={ui.prTab === 'files'} class:on={ui.prTab === 'files'} onclick={() => (ui.prTab = 'files')}>Files changed{#if d?.changed_files} ({d.changed_files}){/if}{#if !embedded} <kbd>2</kbd>{/if}</button>
    </div>

    {#if !d}
      <div class="state">Loading details…</div>
    {:else if ui.prTab === 'files'}
      <PrFiles {ref} threads={d.threads} headSha={d.head_sha} />
    {:else}
      {#if d.body.trim()}
        <section>
          <h3>Description</h3>
          <div class="md desc" class:clamp={!showDesc && d.body.length > 900}>{@html renderMarkdown(d.body)}</div>
          {#if d.body.length > 900}<button class="link" onclick={() => (showDesc = !showDesc)}>{showDesc ? 'Show less' : 'Show more'}</button>{/if}
        </section>
      {/if}

      <section>
        <h3>Checks
          <span class="badge ci-{d.checks.conclusion}">{d.checks.conclusion}</span>
          <span class="dim">{d.checks.passed}/{d.checks.total} passed{#if d.checks.failed} · {d.checks.failed} failed{/if}{#if d.checks.pending} · {d.checks.pending} pending{/if}</span>
        </h3>
        {#if checkItems.length}
          <ul class="checks">
            {#each shownChecks as c, i (`${i}:${c.name}`)}
              <li class="ck-{c.status}"><span class="ic">{checkIcon[c.status]}</span>
                {#if safeHref(c.url)}<a class="mono" href={safeHref(c.url)} target="_blank" rel="noopener noreferrer">{c.name}</a>{:else}<span class="mono">{c.name}</span>{/if}
                <span class="dim">{c.detail.replace('_', ' ')}</span></li>
            {/each}
          </ul>
          {#if hiddenChecks > 0}
            <button class="link" onclick={() => (showPassed = !showPassed)}>{showPassed ? 'Hide' : 'Show'} {hiddenChecks} passed / skipped</button>
          {/if}
          {#if !shownChecks.length && !showPassed}<p class="dim">{d.checks.pending ? 'Checks still running.' : 'All checks passed.'}</p>{/if}
        {:else if d.checks.failed_names.length}
          <ul class="checks">{#each d.checks.failed_names as n}<li class="ck-failed"><span class="ic">✗</span> <span class="mono">{n}</span> <span class="dim">failure</span></li>{/each}</ul>
        {:else if d.checks.total > 0}
          <p class="dim">{d.checks.pending ? 'Checks still running.' : 'All checks passed.'}</p>
        {:else}<p class="dim">No checks reported.</p>{/if}
      </section>

      <section>
        <h3>Reviews <span class="badge rv-{view?.review_state}">{(view?.review_state ?? 'none').replace('_', ' ')}</span></h3>
        {#if reviewers.length || d.requested_teams.length}
          <ul class="reviewers">
            {#each reviewers as r (r.who)}
              <li class="rv-{r.state}"><span class="ic">{r.state === 'approved' ? '✓' : r.state === 'changes_requested' ? '✗' : r.state === 'requested' ? '◔' : '💬'}</span>
                <strong>@{r.who}</strong> <span class="dim">{r.state === 'requested' ? 'review requested' : reviewLabel[r.state]}</span></li>
            {/each}
            {#each d.requested_teams as t}<li><span class="ic">◔</span> <strong>team/{t}</strong> <span class="dim">review requested</span></li>{/each}
          </ul>
        {/if}
        {#each d.reviews.filter((r) => r.body.trim() || r.state === 'approved' || r.state === 'changes_requested') as r (r.id)}
          <div class="card" class:newc={isNew(r.submitted_at, r.author)}>
            <div class="ch"><strong>@{r.author}</strong> <span class="badge rs-{r.state}">{reviewLabel[r.state]}</span><span class="dim">{r.submitted_at ? relTime(r.submitted_at, ui.now) + ' ago' : ''}</span>{#if isNew(r.submitted_at, r.author)}<span class="newtag">new</span>{/if}</div>
            {#if r.body}<div class="md">{@html renderMarkdown(r.body)}</div>{/if}
          </div>
        {:else}<p class="dim">No reviews yet.</p>{/each}
      </section>

      <section>
        <h3>Review threads <span class="dim">{openThreads.length} open / {d.threads.length}</span></h3>
        {#each openThreads as t (t.id)}
          <div class="card thread" class:newc={threadHasNew(t)}>
            <div class="ch">
              <button class="link mono" onclick={() => viewInDiff(t.path)} title="Show in the diff">{t.path}{t.line ? `:${t.line}` : ''}</button>
              {#if t.is_outdated}<span class="badge">outdated</span>{/if}
              {#if threadHasNew(t)}<span class="newtag">new</span>{/if}
            </div>
            {#each t.comments as c (c.id)}
              <div class="cm"><strong>@{c.author}</strong> <span class="dim">{relTime(c.created_at, ui.now)} ago</span>{#if isNew(c.created_at, c.author)}<span class="newtag">new</span>{/if}
                <div class="md">{@html renderMarkdown(c.body)}</div></div>
            {/each}
          </div>
        {:else}<p class="dim">{d.threads.length ? 'All threads resolved.' : 'No review threads.'}</p>{/each}
        {#if resolvedThreads.length}
          <details class="rquiet" open={ui.showResolved || undefined}>
            <summary>✓ {resolvedThreads.length} resolved</summary>
            {#each resolvedThreads as t (t.id)}
              <details class="rthread">
                <summary><span class="mono">{t.path}{t.line ? `:${t.line}` : ''}</span> · @{t.comments[0]?.author ?? '?'}: {(t.comments[0]?.body ?? '').split('\n')[0].slice(0, 80)}</summary>
                <div class="card thread resolved">
                  {#each t.comments as c (c.id)}
                    <div class="cm"><strong>@{c.author}</strong> <span class="dim">{relTime(c.created_at, ui.now)} ago</span>
                      <div class="md">{@html renderMarkdown(c.body)}</div></div>
                  {/each}
                </div>
              </details>
            {/each}
          </details>
        {/if}
      </section>

      {#if comments.length}
        <section>
          <h3>Conversation <span class="dim">{comments.length} comment{comments.length === 1 ? '' : 's'}</span></h3>
          {#if visibleComments.length < comments.length}
            <button class="link" onclick={() => (showAllComments = true)}>Show {comments.length - visibleComments.length} earlier comments</button>
          {/if}
          {#each visibleComments as c (c.id)}
            <div class="card">{@render commentBlock(c.author, c.created_at, c.body, isNew(c.created_at, c.author))}</div>
          {/each}
        </section>
      {/if}

      {#if full && full.events.length}
        <details>
          <summary>Activity log ({full.events.length})</summary>
          {#each full.events as e (e.id)}
            <div class="ev"><span class="dim">{relTime(e.at, ui.now)}</span> <span class="mono">{e.kind}</span></div>
          {/each}
        </details>
      {/if}
    {/if}
  </div>
{/if}

<style>
  .pr { flex: 1; overflow-y: auto; padding: var(--sp-4) var(--sp-5) var(--sp-6); min-height: 0; }
  .pr > header, .pr > section, .pr > details { max-width: 900px; }
  .state { padding: var(--sp-5); color: var(--fg-dim); }
  .t1 { display: flex; align-items: baseline; gap: 8px; }
  h2 { margin: 0; font-size: var(--fs-lg); line-height: var(--lh-tight); font-weight: 650; }
  h3 { margin: var(--sp-5) 0 var(--sp-2); font-size: var(--fs-base); font-weight: 650; color: var(--fg); display: flex; gap: var(--sp-2); align-items: center; }
  .meta { display: flex; flex-wrap: wrap; gap: 2px var(--sp-3); color: var(--fg-dim); font-size: var(--fs-xs); margin: 2px 0 var(--sp-2); align-items: center; }
  .meta > :global(*) + :global(*)::before { content: '·'; margin-right: var(--sp-3); color: var(--fg-faint); }
  .meta .mono { font-size: var(--fs-xs); }
  .meta a.ref { color: var(--fg-dim); text-decoration: none; }
  .meta a.ref:hover { color: var(--accent); text-decoration: underline; }
  .mstate { font-weight: 600; } .mstate.ok { color: var(--ok); } .mstate.warn { color: var(--warn); } .mstate.err { color: var(--err); }
  .stat { display: inline-flex; align-items: center; gap: 6px; color: var(--fg-dim); font-size: var(--fs-xs); white-space: nowrap; }
  .dot { width: 7px; height: 7px; border-radius: 50%; background: var(--fg-faint); flex: none; }
  .dot.live { animation: dotpulse 1.2s ease-in-out infinite; }
  @keyframes dotpulse { 50% { opacity: 0.3; } }
  .d-mine { background: var(--accent); box-shadow: 0 0 0 3px var(--accent-soft); }
  .d-warn { background: var(--warn); } .d-err { background: var(--err); } .d-ok { background: var(--ok); }
  .d-info { background: var(--accent); } .d-merged { background: var(--merged); }
  .why { display: flex; flex-wrap: wrap; gap: 5px; margin: 0 0 10px; align-items: center; }
  .label { font-size: var(--fs-xs); border-radius: 9px; padding: 0 8px; background: var(--bg-sel); color: var(--fg-dim); line-height: 18px; }
  .actions { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; }
  .actions kbd { margin-left: 4px; opacity: 0.7; }
  .sessions { list-style: none; margin: var(--sp-2) 0 0; padding: 0; display: flex; flex-direction: column; gap: 4px; }
  .sess {
    display: flex; align-items: center; gap: 8px; width: 100%; text-align: left;
    padding: 3px 8px; border: 0; border-radius: var(--r); background: transparent;
    font: inherit; font-size: var(--fs-sm); color: var(--fg); cursor: pointer;
  }
  .sess:hover { background: var(--ctl); }
  .sess.done { opacity: 0.7; }
  .sess .kind { font-size: var(--fs-xs); font-weight: 600; color: var(--fg-dim); flex: none; }
  .sess .k-review { color: var(--accent); }
  .sess .stitle { flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .sess .age { flex: none; }
  .sess .go { color: var(--fg-dim); flex: none; }
  .tasks { margin-top: 8px; font-size: var(--fs-sm); color: var(--fg-dim); }
  .link { background: none; border: 0; color: var(--accent); padding: 0 4px; text-decoration: underline; cursor: pointer; font: inherit; }
  .tabs { display: flex; gap: 2px; margin-top: var(--sp-4); box-shadow: 0 1px 0 var(--border); position: sticky; top: calc(var(--sp-4) * -1); background: var(--bg); z-index: 5; padding-top: 4px; }
  .tabs button { background: transparent; padding: 4px 12px; border-radius: 6px 6px 0 0; color: var(--fg-dim); border-bottom: 2px solid transparent; }
  .tabs button.on { color: var(--fg-title); font-weight: 600; border-bottom-color: var(--accent); }
  .tabs kbd { opacity: 0.55; margin-left: 4px; }
  .badge { font-size: var(--fs-xs); border: 0; background: var(--ctl); border-radius: 9px; padding: 0 7px; color: var(--fg-dim); text-transform: none; letter-spacing: 0; white-space: nowrap; }
  .st-open, .badge.ok { color: var(--ok); } .badge.st-open, .badge.ok { background: var(--ok-soft); }
  .st-merged { color: var(--merged); } .badge.st-merged { background: var(--merged-soft); }
  .st-closed, .ci-failure, .rv-changes_requested, .rs-changes_requested, .badge.err { color: var(--err); } .badge.st-closed, .badge.ci-failure, .badge.rv-changes_requested, .badge.rs-changes_requested, .badge.err { background: var(--err-soft); }
  .ci-success, .rv-approved, .rs-approved { color: var(--ok); } .badge.ci-success, .badge.rv-approved, .badge.rs-approved { background: var(--ok-soft); }
  .ci-pending, .badge.warn { color: var(--warn); } .badge.ci-pending, .badge.warn { background: var(--warn-soft); }
  .a { color: var(--ok); } .del { color: var(--err); }
  .dim { color: var(--fg-faint); font-size: var(--fs-sm); font-weight: normal; text-transform: none; letter-spacing: 0; }
  .checks, .reviewers { list-style: none; margin: 0 0 4px; padding: 0; }
  .checks li, .reviewers li { padding: 2px 0; display: flex; gap: 6px; align-items: baseline; }
  .checks a { color: var(--accent); text-decoration: none; } .checks a:hover { text-decoration: underline; }
  .ic { width: 1.2em; text-align: center; font-weight: 700; }
  .ck-failed .ic, .rv-changes_requested .ic { color: var(--err); }
  .ck-passed .ic, .rv-approved .ic { color: var(--ok); }
  .ck-pending .ic, .rv-requested .ic { color: var(--warn); }
  .ck-skipped .ic { color: var(--fg-faint); }
  .card { border: 0; border-radius: var(--r-lg); padding: var(--sp-3); margin-bottom: 8px; background: var(--bg-elev); }
  .card.newc, .cm.newc { border-left: 3px solid var(--accent); }
  .thread.resolved { opacity: 0.65; }
  .rquiet > summary, .rthread > summary { color: var(--fg-faint); font-size: var(--fs-xs); cursor: pointer; padding: 1px 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .rthread { margin-left: 12px; }
  .rthread[open] > summary { white-space: normal; }
  .ch { display: flex; gap: 8px; align-items: center; margin-bottom: 4px; flex-wrap: wrap; }
  .cm { border-top: 1px solid var(--border); padding-top: 6px; margin-top: 6px; }
  .cm:first-of-type { border-top: 0; margin-top: 0; padding-top: 0; }
  .newtag { font-size: var(--fs-xs); color: var(--accent); border: 0; background: var(--accent-soft); border-radius: 8px; padding: 0 5px; }
  .md { overflow-wrap: anywhere; }
  .md :global(p) { margin: 4px 0; }
  .md :global(p.h) { font-weight: 650; margin-top: 10px; }
  .md :global(p.h1), .md :global(p.h2) { font-size: 1.08em; }
  .md :global(pre) { background: var(--bg-sunk); padding: 6px 8px; border-radius: 5px; overflow-x: auto; }
  .md :global(code) { background: var(--bg-sunk); padding: 0 4px; border-radius: 3px; font-size: 0.92em; }
  .md :global(pre code) { background: none; padding: 0; }
  .md :global(ul), .md :global(ol) { margin: 4px 0; padding-left: 22px; }
  .md :global(li.task) { list-style: none; margin-left: -18px; }
  .md :global(blockquote) { margin: 4px 0; padding: 0 10px; border-left: 3px solid var(--border-strong); color: var(--fg-dim); }
  .md :global(a) { color: var(--accent); }
  .md :global(table) { border-collapse: collapse; margin: 6px 0; font-size: 0.95em; }
  .md :global(th), .md :global(td) { border: 1px solid var(--border); padding: 2px 8px; }
  .md :global(hr) { border: 0; border-top: 1px solid var(--border); }
  .desc.clamp { max-height: 15em; overflow: hidden; mask-image: linear-gradient(#000 70%, transparent); }
  .ev { font-size: var(--fs-sm); padding: 1px 0; }
  details { margin-top: 12px; color: var(--fg-dim); }
  @media (max-width: 800px) {
    .pr { padding: var(--sp-4) var(--sp-3) calc(var(--sp-6) + env(safe-area-inset-bottom)); overflow-x: hidden; }
    .t1 { flex-wrap: wrap; row-gap: 4px; }
    h2 { flex: 1 1 100%; overflow-wrap: anywhere; }
    .meta { overflow-wrap: anywhere; }
    .actions button { flex: 1 1 auto; }
    .actions :global(.menu) { flex: none; }
    .sess { flex-wrap: wrap; min-height: 44px; padding: var(--sp-2); }
    .sess .stitle { flex: 1 1 60%; white-space: normal; }
    .tabs { position: sticky; top: calc(var(--sp-4) * -1); }
    .tabs button { flex: 1; min-height: 44px; border-radius: 0; }
    .meta a.ref, .checks a { display: inline-flex; align-items: center; min-height: 44px; }
    .meta > :global(*) + :global(*)::before { display: none; }
    .meta { gap: 0 var(--sp-3); }
    .link { min-height: 44px; padding: 0 var(--sp-2); text-align: left; overflow-wrap: anywhere; }
    .checks li, .reviewers li { padding: 8px 0; flex-wrap: wrap; }
    .checks .mono { overflow-wrap: anywhere; min-width: 0; }
    .md :global(table) { display: block; max-width: 100%; overflow-x: auto; }
    .md :global(img) { max-width: 100%; height: auto; }
    .rquiet > summary, .rthread > summary { padding: 10px 0; min-height: 44px; box-sizing: border-box; }
    summary { min-height: 44px; display: list-item; padding-top: 10px; box-sizing: border-box; }
    .thread .ch .link { white-space: normal; }
    h3 { flex-wrap: wrap; }
  }
</style>
