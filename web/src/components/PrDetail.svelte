<script lang="ts">
  import {
    loadPr, openSnoozePicker, openTask, startPrTask, store, ui,
  } from '../lib/app.svelte';
  import { relTime, renderMarkdown } from '../lib/format';
  import { prKey } from '../lib/reduce';
  import { isSnoozed } from '../lib/snooze';
  import type { PrRef, PrReviewState } from '../lib/types';
  import PrTags from './PrTags.svelte';

  let { ref }: { ref: PrRef } = $props();

  const key = $derived(prKey(ref));
  const view = $derived(store.prs[key] ?? null);
  const full = $derived(store.prDetail[key] ?? null);
  const d = $derived(full?.detail ?? null);
  const snoozed = $derived(!!view && (view.snoozed || isSnoozed(view, ui.now)));
  let busy = $state(false);

  // Load + mark seen when the PR is opened; refetch when the poller reports changes.
  let lastKey = '';
  $effect(() => {
    const k = key;
    if (k !== lastKey) {
      lastKey = k;
      void loadPr(ref, true);
    }
  });
  let sig = '';
  $effect(() => {
    const v = view;
    const s = v ? `${v.last_activity}|${v.head_sha}|${v.ci_state}|${v.review_state}|${v.state}` : '';
    if (sig && s && s !== sig) void loadPr(ref, false);
    sig = s;
  });

  const reviewLabel: Record<PrReviewState, string> = {
    approved: 'approved', changes_requested: 'changes requested', commented: 'commented', dismissed: 'dismissed', pending: 'pending',
  };

  async function start(kind: 'review' | 'work') {
    busy = true;
    await startPrTask(ref, kind);
    busy = false;
  }
  const noRepo = $derived(!!view && view.repo_id === null);
  const tip = $derived(noRepo ? 'Register this repo first (no registered repo matches owner/repo)' : '');
</script>

{#if !view && !d}
  <div class="state">Loading pull request…</div>
{:else}
  <div class="pr" data-scroll>
    <header>
      <div class="t1">
        <span class="badge st-{view?.state ?? d?.state}">{view?.state ?? d?.state}</span>
        {#if view?.draft}<span class="badge">draft</span>{/if}
        <h2>{view?.title ?? d?.title}</h2>
      </div>
      <div class="meta">
        <span class="mono">{ref.owner}/{ref.repo}#{ref.number}</span>
        <span>by <strong>@{view?.author ?? d?.author}</strong> <PrTags tags={view?.author_tags} /></span>
        {#if view}<span class="role">{view.my_role}</span>{/if}
        {#if view}<span class="mono">{view.base_ref} ← {view.head_ref}</span>{/if}
        {#if d?.mergeable_state}<span>merge: {d.mergeable_state}</span>{/if}
        {#if view}<span title={view.last_activity}>updated {relTime(view.last_activity, ui.now)} ago</span>{/if}
        {#if snoozed}<span class="badge warn">snoozed</span>{/if}
      </div>
      <div class="actions">
        {#if view?.html_url}<a class="btn" href={view.html_url} target="_blank" rel="noopener noreferrer">Open on {ref.forge} ↗</a>{/if}
        <button class="primary" disabled={busy || noRepo} title={tip} onclick={() => start('review')}>Start review task</button>
        <button disabled={busy || noRepo} title={tip} onclick={() => start('work')}>Start work task</button>
        <button class="ghost" onclick={openSnoozePicker} title="Snooze (s)">Snooze… <kbd>s</kbd></button>
      </div>
      {#if view && view.task_ids.length}
        <div class="tasks">Tasks:
          {#each view.task_ids as id}
            <button class="link" onclick={() => openTask(id)}>{store.tasks[id]?.title ?? id}</button>
          {/each}
        </div>
      {/if}
    </header>

    {#if !d}
      <div class="state">Loading details…</div>
    {:else}
      <section>
        <h3>Checks
          <span class="badge ci-{d.checks.conclusion}">{d.checks.conclusion}</span>
          <span class="dim">{d.checks.passed}/{d.checks.total} passed{#if d.checks.failed} · {d.checks.failed} failed{/if}{#if d.checks.pending} · {d.checks.pending} pending{/if}</span>
        </h3>
        {#if d.checks.failed_names.length}
          <ul class="checks">
            {#each d.checks.failed_names as n}<li><span class="x">✗</span> <span class="mono">{n}</span> <span class="dim">failure</span></li>{/each}
          </ul>
        {:else if d.checks.total > 0}
          <p class="dim">{d.checks.pending ? 'Checks still running.' : 'All checks passed.'}</p>
        {:else}<p class="dim">No checks reported.</p>{/if}
      </section>

      <section>
        <h3>Reviews <span class="badge rv-{view?.review_state}">{(view?.review_state ?? 'none').replace('_', ' ')}</span></h3>
        {#if d.requested_reviewers.length || d.requested_teams.length}
          <p class="dim">Requested: {[...d.requested_reviewers.map((r) => '@' + r), ...d.requested_teams.map((t) => 'team/' + t)].join(', ')}</p>
        {/if}
        {#each d.reviews as r (r.id)}
          <div class="card">
            <div class="ch"><strong>@{r.author}</strong> <span class="badge rs-{r.state}">{reviewLabel[r.state]}</span><span class="dim">{r.submitted_at ? relTime(r.submitted_at, ui.now) + ' ago' : ''}</span></div>
            {#if r.body}<div class="md">{@html renderMarkdown(r.body)}</div>{/if}
          </div>
        {:else}<p class="dim">No reviews yet.</p>{/each}
      </section>

      <section>
        <h3>Review threads <span class="dim">{d.threads.filter((t) => !t.is_resolved).length} open / {d.threads.length}</span></h3>
        {#each d.threads as t (t.id)}
          <div class="card thread" class:resolved={t.is_resolved}>
            <div class="ch">
              <span class="mono">{t.path}{t.line ? `:${t.line}` : ''}</span>
              {#if t.is_resolved}<span class="badge">resolved</span>{/if}
              {#if t.is_outdated}<span class="badge">outdated</span>{/if}
            </div>
            {#each t.comments as c (c.id)}
              <div class="cm"><strong>@{c.author}</strong> <span class="dim">{relTime(c.created_at, ui.now)} ago</span>
                <div class="md">{@html renderMarkdown(c.body)}</div></div>
            {/each}
          </div>
        {:else}<p class="dim">No review threads.</p>{/each}
      </section>

      {#if d.comments.length}
        <section>
          <h3>Conversation</h3>
          {#each d.comments as c (c.id)}
            <div class="card"><div class="ch"><strong>@{c.author}</strong> <span class="dim">{relTime(c.created_at, ui.now)} ago</span></div>
              <div class="md">{@html renderMarkdown(c.body)}</div></div>
          {/each}
        </section>
      {/if}

      {#if d.body}
        <section><h3>Description</h3><div class="md">{@html renderMarkdown(d.body)}</div></section>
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
  .pr { flex: 1; overflow-y: auto; padding: 14px 18px 40px; min-height: 0; }
  .state { padding: 28px; color: var(--fg-dim); }
  .t1 { display: flex; align-items: baseline; gap: 8px; }
  h2 { margin: 0; font-size: 16px; line-height: 1.3; }
  h3 { margin: 18px 0 6px; font-size: 12px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--fg-dim); display: flex; gap: 8px; align-items: center; }
  .meta { display: flex; flex-wrap: wrap; gap: 4px 14px; color: var(--fg-dim); font-size: 12px; margin: 6px 0 10px; align-items: center; }
  .role { text-transform: capitalize; }
  .actions { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; }
  .btn { display: inline-block; padding: 3px 9px; border: 1px solid var(--border-strong); border-radius: 5px; color: inherit; text-decoration: none; background: var(--bg-elev); }
  .btn:hover { background: var(--bg-hover); }
  .tasks { margin-top: 8px; font-size: 12px; color: var(--fg-dim); }
  .link { background: none; border: 0; color: var(--accent); padding: 0 4px; text-decoration: underline; }
  .badge { font-size: 10.5px; border: 1px solid var(--border-strong); border-radius: 9px; padding: 0 7px; color: var(--fg-dim); text-transform: none; letter-spacing: 0; white-space: nowrap; }
  .st-open { color: var(--ok); border-color: var(--ok); }
  .st-merged { color: #8250df; border-color: #8250df; }
  .st-closed, .ci-failure, .rv-changes_requested, .rs-changes_requested { color: var(--err); border-color: var(--err); }
  .ci-success, .rv-approved, .rs-approved { color: var(--ok); border-color: var(--ok); }
  .ci-pending, .warn { color: var(--warn); border-color: var(--warn); }
  .dim { color: var(--fg-faint); font-size: 12px; font-weight: normal; text-transform: none; letter-spacing: 0; }
  .checks { list-style: none; margin: 0; padding: 0; }
  .checks li { padding: 2px 0; }
  .x { color: var(--err); font-weight: 700; }
  .card { border: 1px solid var(--border); border-radius: 7px; padding: 8px 10px; margin-bottom: 8px; background: var(--bg-elev); }
  .thread.resolved { opacity: 0.65; }
  .ch { display: flex; gap: 8px; align-items: center; margin-bottom: 4px; }
  .cm { border-top: 1px solid var(--border); padding-top: 6px; margin-top: 6px; }
  .cm:first-of-type { border-top: 0; margin-top: 0; padding-top: 0; }
  .md :global(p) { margin: 4px 0; }
  .md :global(pre) { background: var(--bg-sunk); padding: 6px 8px; border-radius: 5px; overflow-x: auto; }
  .ev { font-size: 12px; padding: 1px 0; }
  details { margin-top: 18px; color: var(--fg-dim); }
</style>
