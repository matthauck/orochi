<script lang="ts">
  import { tick } from 'svelte';
  import {
    currentRoute, cursorIndex, cyclePrSort, items, navigate, prefetchFor, sections, setCursor, setCursorKey, setListMode, setPrTable, setShowSnoozed, store,
    toggleShowArchived, toggleShowDone, ui,
  } from '../lib/app.svelte';
  import { relTime } from '../lib/format';
  import { inboxEmptyState } from '../lib/inboxempty';
  import { activeHost, draftMode, PR_SORT_LABEL, parseFilter, setTerm, type ListMode } from '../lib/lists';
  import { isOpenRow, openTarget } from '../lib/nav';
  import { isQuestionTool } from '../lib/questions';
  import { draftSignal, prSignal, taskSignal, type Signal } from '../lib/rowsignal';
  import { prSessionBadge } from '../lib/prtasks';
  import RefreshButton from './RefreshButton.svelte';
  import { isSnoozed } from '../lib/snooze';

  // Primary navigation: four places. Board/Tree are views of Tasks; Ignoring and the snooze/done/archive
  // filters live in the View menu (and the palette), not in the nav.
  type Primary = 'inbox' | 'prs' | 'tasks' | 'drafts';
  const primary: Array<[Primary, string]> = [['inbox', 'Inbox'], ['prs', 'PRs'], ['tasks', 'Tasks'], ['drafts', 'Drafts']];
  const groupOf = (m: ListMode): Primary => (m === 'ignoring' ? 'inbox' : m === 'board' || m === 'tree' ? 'tasks' : (m as Primary));
  const taskViews: Array<[ListMode, string]> = [['tasks', 'List'], ['board', 'Board'], ['tree', 'By repo']];

  const group = $derived(groupOf(ui.listMode));
  const counts = $derived.by(() => ({
    inbox: store.inbox.filter((i) => !i.snoozed_until).length,
    prs: Object.values(store.prs).filter((p) => p.state === 'open' && !(p.snoozed || isSnoozed(p, ui.now))).length,
    tasks: Object.values(store.tasks).filter((t) => !t.done_at && !t.archived_at).length,
    drafts: Object.values(store.drafts).filter((d) => d.status === 'pending' || d.status === 'approving').length,
  }));
  /** Counts that mean "waiting on you" are emphasised; the others are just totals. */
  const urgent: Record<Primary, boolean> = { inbox: true, prs: false, tasks: false, drafts: true };

  const emptyInbox = $derived(inboxEmptyState({ loaded: ui.loaded, conn: ui.conn, forges: store.forge }));
  const filtering = $derived(!!ui.filter.trim());
  const hasTerms = $derived(parseFilter(ui.filter).terms.length > 0);
  const prMode = $derived(ui.listMode === 'inbox' || ui.listMode === 'prs');
  const secs = $derived(sections());
  const flat = $derived(items());
  const route = $derived(currentRoute());
  const cur = $derived(cursorIndex(flat));
  const cursorRowKey = $derived(cur >= 0 ? flat[cur].key : null);

  function goPrimary(p: Primary) {
    if (p === 'tasks') setListMode(group === 'tasks' ? ui.listMode : ui.tasksMode);
    else setListMode(p);
  }

  // Warm the caches for the row the cursor rests on (debounced), so opening it is instant.
  $effect(() => {
    const it = cur >= 0 ? flat[cur] : null;
    if (it && ui.focus === 'list') prefetchFor(it);
  });

  // ---- the cursor follows its row, and is committed so a vanished row hands over to its neighbour ----
  $effect(() => {
    if (cur >= 0 && flat[cur] && (ui.cursorKey !== flat[cur].key || ui.cursorAt !== cur)) setCursorKey(flat[cur].key, cur);
  });

  // ---- scroll anchoring: rows inserted/removed above the viewport must not move what you are aiming at ----
  let scroller: HTMLElement | undefined = $state();
  let hoverKey: string | null = null;
  let anchor: { key: string; top: number } | null = null;
  let newAbove = $state(false);

  const rowEl = (key: string) => scroller?.querySelector<HTMLElement>(`[data-key="${CSS.escape(key)}"]`) ?? null;
  $effect.pre(() => {
    flat; // re-run (before the DOM updates) whenever the rows change
    if (!scroller) return;
    const box = scroller.getBoundingClientRect();
    let el = hoverKey ? rowEl(hoverKey) : null;
    if (!el) {
      // Otherwise the first row that is at least partly visible.
      el = [...scroller.querySelectorAll<HTMLElement>('[data-key]')].find((r) => r.getBoundingClientRect().bottom > box.top + 4) ?? null;
    }
    anchor = el ? { key: el.dataset.key!, top: el.getBoundingClientRect().top } : null;
  });
  $effect(() => {
    flat;
    const a = anchor;
    anchor = null;
    if (!a || !scroller) return;
    const el = rowEl(a.key);
    if (!el) return;
    const delta = el.getBoundingClientRect().top - a.top;
    if (Math.abs(delta) > 0.5) {
      scroller.scrollTop += delta;
      if (delta > 0) newAbove = true;
    }
  });
  function onScroll() {
    if (scroller && scroller.scrollTop < 4) newAbove = false;
  }
  function toTop() {
    scroller?.scrollTo({ top: 0, behavior: 'smooth' });
    newAbove = false;
  }

  // ---- keep the cursor row visible (j/k, g g, opening via route) without fighting manual scrolling ----
  let lastCursorKey: string | null = null;
  $effect(() => {
    const k = cursorRowKey;
    if (k === lastCursorKey) return;
    lastCursorKey = k;
    if (!k) return;
    void tick().then(() => {
      const el = rowEl(k);
      const box = scroller?.getBoundingClientRect();
      if (!el || !box) return;
      const r = el.getBoundingClientRect();
      const stick = 30; // sticky section header height
      if (r.top < box.top + stick) scroller!.scrollTop -= box.top + stick - r.top + 4;
      else if (r.bottom > box.bottom) scroller!.scrollTop += r.bottom - box.bottom + 4;
    });
  });

  // ---- view menu ----
  let menuOpen = $state(false);
  let menuBtn: HTMLButtonElement | undefined = $state();
  const hosts = $derived([...new Set(store.forge.filter((f) => f.enabled).map((f) => f.host.toLowerCase()))]);
  const dMode = $derived(draftMode(ui.filter));
  const curHost = $derived(activeHost(ui.filter));
  function setDrafts(m: 'show' | 'hide' | 'only') {
    ui.filter = setTerm(ui.filter, 'is', 'draft', m === 'only' ? 'pos' : m === 'hide' ? 'neg' : null);
  }
  function setHost(h: string | null) {
    const rest = ui.filter.trim().split(/\s+/).filter((w) => w && !/^-?host:/i.test(w)).join(' ');
    ui.filter = h ? `${rest} host:${h}`.trim() : rest;
  }
  const menuDirty = $derived(prMode ? ui.showSnoozed || ui.prSort !== 'default' : ui.showDone || ui.showArchived);
  function closeMenu(refocus = false) {
    menuOpen = false;
    if (refocus) menuBtn?.focus();
  }
  function onMenuKey(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.stopPropagation();
      closeMenu(true);
    }
  }

  const ageOf = (ts: string | null) => (ui.now ? relTime(ts, ui.now) : '');
  function open(idx: number, it: (typeof flat)[number]) {
    const r = openTarget(it);
    if (!r) return;
    setCursor(idx);
    navigate(r);
  }

  function metaOf(it: (typeof flat)[number]): string {
    const dr = it.draft, t = it.task, ib = it.inbox, p = it.prView;
    if (dr) return `${dr.kind.replace('_', ' ')} from ${dr.source}${dr.pr ? ` · ${dr.pr.owner}/${dr.pr.repo}#${dr.pr.number}` : ''}`;
    if (ib?.draft_id) return `draft${ib.pr ? ` · ${ib.pr.owner}/${ib.pr.repo}#${ib.pr.number}` : ''}`;
    if (it.pr) return `${it.pr.repo}#${it.pr.number}${ib?.author ?? p?.author ? ` · @${ib?.author ?? p?.author}` : ''}`;
    if (t && t.pr_number) return [`${t.kind === 'review' ? 'review of' : 'PR'} ${t.repo_name}#${t.pr_number}`, t.branch].filter(Boolean).join(' · ');
    if (t) return [t.repo_name, t.branch].filter(Boolean).join(' · ');
    return '';
  }
  function signalOf(it: (typeof flat)[number]): Signal | null {
    if (it.draft) return draftSignal(it.draft);
    if (it.inbox?.draft_id) return { text: 'needs approval', tone: 'warn' };
    if (it.pr) {
      const s = prSignal(it.prView, it.inbox);
      const p = it.prView;
      if (p && (p.snoozed || isSnoozed(p, ui.now)) && !s) return { text: 'snoozed', tone: 'dim' };
      return s;
    }
    if (it.task) {
      const tid = it.task.id;
      const questions = Object.values(store.permissions).filter((p) => p.task_id === tid && isQuestionTool(p.tool)).length;
      return taskSignal(it.task, questions);
    }
    return null;
  }
</script>

<div class="panel">
  <nav class="primary" aria-label="Views">
    {#each primary as [p, label]}
      {@const n = counts[p]}
      <button class="nav" class:active={group === p} aria-current={group === p ? 'page' : undefined} onclick={() => goPrimary(p)}>
        {label}{#if n}<span class="cnt" class:urgent={urgent[p]}>{n}</span>{/if}
      </button>
    {/each}
  </nav>

  <div class="tools">
    <input type="text" data-filter aria-label="Filter list" placeholder={prMode ? 'Filter…  is:failing -is:draft host:ghe' : 'Filter…  host:github.com'} bind:value={ui.filter}
      title={prMode ? 'Free text, plus: is:failing|passing|pending|approved|changes|draft|unseen|new|ready|conflicts|review|mine|snoozed|muted, author:, repo:, label:, role:, host:. Prefix with - to negate (-is:draft hides drafts).' : '/ to focus. host: filters by the repo remote host (host:github.com).'}
      onkeydown={(e) => { if (e.key === 'Escape') { ui.filter = ''; (e.target as HTMLElement).blur(); e.stopPropagation(); } if (e.key === 'Enter') (e.target as HTMLElement).blur(); }} />
    <div class="menuwrap">
      <button class="menu-btn" class:dirty={menuDirty} bind:this={menuBtn} aria-haspopup="menu" aria-expanded={menuOpen} onclick={() => (menuOpen = !menuOpen)} title="View options">
        View<span class="caret" aria-hidden="true">▾</span>
      </button>
      {#if menuOpen}
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div class="scrim" onmousedown={() => closeMenu()}></div>
        <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
        <div class="menu" role="group" aria-label="View options" onkeydown={onMenuKey}>
          {#if prMode}
            <label class="mi"><input type="checkbox" checked={ui.showSnoozed} onchange={() => setShowSnoozed(!ui.showSnoozed)} /> Show snoozed and muted</label>
            <button class="mi" onclick={cyclePrSort}>Order: <strong>{PR_SORT_LABEL[ui.prSort]}</strong></button>
            <div class="sep"></div>
            <div class="grp" role="group" aria-label="Draft PRs"><span class="lbl">Drafts</span>
              {#each [['show', 'Show'], ['hide', 'Hide'], ['only', 'Only']] as [m, l]}
                <button class="chipb" class:on={dMode === m} aria-pressed={dMode === m} onclick={() => setDrafts(m as 'show' | 'hide' | 'only')}>{l}</button>
              {/each}
            </div>
            {#if ui.listMode === 'prs'}
              <label class="mi"><input type="checkbox" checked={ui.prTable} onchange={() => setPrTable(!ui.prTable)} /> Table in the main pane <span class="sub">g t</span></label>
            {/if}
            {#if hosts.length > 1}
              <div class="grp" role="group" aria-label="Host"><span class="lbl">Host</span>
                <button class="chipb" class:on={!curHost} aria-pressed={!curHost} onclick={() => setHost(null)}>Any</button>
                {#each hosts as h}
                  <button class="chipb" class:on={curHost === h} aria-pressed={curHost === h} onclick={() => setHost(h)}>{h}</button>
                {/each}
              </div>
            {/if}
            <div class="sep"></div>
            <button class="mi" class:on={ui.listMode === 'ignoring'} onclick={() => { setListMode(ui.listMode === 'ignoring' ? 'inbox' : 'ignoring'); closeMenu(); }}>
              {ui.listMode === 'ignoring' ? 'Back to inbox' : 'Ignoring report'}<span class="sub">review requests you never opened</span>
            </button>
          {:else}
            {#if hosts.length > 1}
              <div class="grp" role="group" aria-label="Host"><span class="lbl">Host</span>
                <button class="chipb" class:on={!curHost} aria-pressed={!curHost} onclick={() => setHost(null)}>Any</button>
                {#each hosts as h}
                  <button class="chipb" class:on={curHost === h} aria-pressed={curHost === h} onclick={() => setHost(h)}>{h}</button>
                {/each}
              </div>
              <div class="sep"></div>
            {/if}
            <label class="mi"><input type="checkbox" checked={ui.showDone} onchange={toggleShowDone} /> Show done tasks</label>
            <label class="mi"><input type="checkbox" checked={ui.showArchived} onchange={toggleShowArchived} /> Show archived tasks</label>
          {/if}
          <div class="sep"></div>
          <div class="tip">More views and toggles: <kbd>⌘K</kbd></div>
        </div>
      {/if}
    </div>
  </div>

  {#if prMode && store.forge.some((f) => f.enabled)}
    <div class="syncbar"><RefreshButton /></div>
  {/if}

  {#if group === 'tasks'}
    <div class="seg" role="group" aria-label="Task view">
      {#each taskViews as [m, label]}
        <button class:active={ui.listMode === m} aria-pressed={ui.listMode === m} onclick={() => setListMode(m)}>{label}</button>
      {/each}
    </div>
  {:else if ui.listMode === 'ignoring'}
    <div class="crumb">Ignoring report <button class="link" onclick={() => setListMode('inbox')}>Back to inbox</button></div>
  {/if}

  <div class="scroll" bind:this={scroller} onscroll={onScroll} onmouseleave={() => (hoverKey = null)} role="presentation">
    {#if newAbove}
      <button class="newabove" onclick={toTop}>↑ New items above</button>
    {/if}
    {#if flat.length === 0}
      <div class="empty">
        {#if filtering}
          <p>No matches for <strong>{ui.filter.trim()}</strong>.{#if prMode && !hasTerms} Try <code>is:failing</code>, <code>author:name</code> or <code>label:bug</code>.{/if}</p>
          <button class="sm" onclick={() => (ui.filter = '')}>Clear filter</button>
        {:else if ui.listMode === 'inbox'}
          {#if emptyInbox.kind === 'loading'}
            <p class="lead">Loading…</p>
          {:else if emptyInbox.kind === 'offline'}
            <p class="lead">Not connected to the daemon.</p>
            <p class="hint">{ui.conn === 'connecting' ? 'Connecting…' : 'Reconnecting; the inbox fills in once it is back.'}</p>
          {:else if emptyInbox.kind === 'not_synced'}
            <p class="lead">Not synced yet.</p>
            <p class="hint">GitHub ({emptyInbox.hosts.join(', ')}) only syncs when you ask. Refresh to pull your PRs and review requests.</p>
            <RefreshButton />
          {:else if emptyInbox.kind === 'syncing'}
            <p class="lead">Syncing with {emptyInbox.hosts.join(', ')}…</p>
            <p class="hint">The first poll hasn't finished, so PRs may still show up here.</p>
          {:else if emptyInbox.kind === 'sync_failed'}
            <p class="lead">Can't confirm inbox zero.</p>
            <p class="hint">The last sync with {emptyInbox.hosts.join(', ')} failed{emptyInbox.error ? `: ${emptyInbox.error}` : ''}. Retry with Refresh (g R).</p>
          {:else}
            <p class="lead"><strong>Inbox zero.</strong> Nothing needs you right now.</p>
            <p class="hint">{#if emptyInbox.prs}Review requests, feedback on your PRs, failing CI and agents waiting on you land here. <kbd>space</kbd> <kbd>o</kbd> lists every open PR.{:else}Agents waiting on you land here. No forge is configured, so PRs aren't tracked (see the README).{/if}</p>
          {/if}
        {:else if ui.listMode === 'prs'}
          <p class="lead">No open pull requests mirrored yet.</p>
          <p class="hint">{store.forge.length ? 'Press Refresh (g R) to sync from the forge.' : 'No forge is configured; see the README.'}</p>
        {:else if ui.listMode === 'ignoring'}
          <p class="lead">Nothing ignored.</p><p class="hint">Every review request has been opened.</p>
        {:else if ui.listMode === 'drafts'}
          <p class="lead">No drafts.</p><p class="hint">Agents and rules propose replies, reviews and pushes here for your approval.</p>
        {:else}
          <p class="lead">No tasks.</p><p class="hint">Press <kbd>n</kbd> to start one.</p>
        {/if}
      </div>
    {/if}
    {#each secs as s (s.id)}
      {@const unseenN = s.items.filter((i) => i.prView?.unseen && !i.draftId).length}
      <div class="sec"><span>{s.label}</span><span class="count">{#if unseenN && prMode}<span class="un">{unseenN} new</span>{/if}{s.items.length}</span></div>
      {#each s.items as it (it.key)}
        {@const idx = flat.indexOf(it)}
        {@const p = it.draftId ? null : it.prView}
        {@const sig = signalOf(it)}
        {@const sess = it.pr && !it.draftId ? prSessionBadge(it.prView, store.tasks) : null}
        {@const isOpen = isOpenRow(it, route)}
        <button class="row" class:cursor={cursorRowKey === it.key && ui.focus === 'list'} class:open={isOpen}
          data-key={it.key} data-cursor={cursorRowKey === it.key} aria-current={isOpen ? 'true' : undefined}
          disabled={!openTarget(it)}
          onmouseenter={() => { hoverKey = it.key; prefetchFor(it); }}
          onmouseleave={() => prefetchFor(null)}
          onclick={() => open(idx, it)}>
          <span class="l1">
            {#if p?.unseen}<span class="dot" title="unseen activity"></span>{/if}
            <span class="title" class:unseen={p?.unseen}>{it.draft?.title ?? it.task?.title ?? it.inbox?.title ?? ''}</span>
            {#if p?.draft}<span class="draftb" title="Draft pull request">Draft</span>{/if}
            <span class="age" title={it.since ?? ''}>{ageOf(it.since)}</span>
          </span>
          <span class="l2">
            <span class="meta">{metaOf(it)}</span>
            {#if sig}
              <span class="sig {sig.tone}" title={sig.title ?? ''}><i class:live={sig.live}></i>{sig.text}{#if sig.more}<span class="more">+{sig.more}</span>{/if}</span>
              {#if sig.sub}<span class="subw" title="Running now: {sig.subFull}" aria-label="Running now: {sig.subFull}"><i></i>{sig.sub}</span>{/if}
            {/if}
            {#if sess}<span class="sess {sess.tone}" title="Session on this PR: {sess.title}"><i class:live={sess.live}></i>{sess.text}</span>{/if}
          </span>
        </button>
      {/each}
    {/each}
  </div>
</div>

<style>
  .panel { display: flex; flex-direction: column; height: 100%; min-height: 0; position: relative; }

  /* primary nav */
  .primary { display: flex; gap: 2px; padding: var(--sp-2) var(--sp-2) 0; border-bottom: 1px solid var(--border); }
  .nav {
    flex: 1; display: inline-flex; align-items: center; justify-content: center; gap: 6px;
    background: transparent; border: 0; border-bottom: 2px solid transparent; border-radius: var(--r) var(--r) 0 0;
    padding: 6px 4px 7px; color: var(--fg-dim); font-weight: 500; white-space: nowrap;
  }
  .nav:hover { background: var(--bg-hover); color: var(--fg); }
  .nav.active { color: var(--fg); border-bottom-color: var(--accent); font-weight: 650; }
  .cnt { font-size: var(--fs-xs); color: var(--fg-faint); font-variant-numeric: tabular-nums; font-weight: 500; }
  .cnt.urgent { background: var(--accent-soft); color: var(--accent); border-radius: var(--r-pill); padding: 0 7px; font-weight: 650; }

  .tools { display: flex; gap: var(--sp-2); padding: var(--sp-2); align-items: center; }
  .tools input { flex: 1; min-width: 0; }
  .menuwrap { position: relative; }
  .menu-btn { display: inline-flex; align-items: center; gap: 4px; color: var(--fg-dim); white-space: nowrap; }
  .menu-btn.dirty { color: var(--accent); border-color: color-mix(in srgb, var(--accent) 50%, var(--border-strong)); }
  .caret { font-size: 10px; }
  .scrim { position: fixed; inset: 0; z-index: 19; }
  .menu {
    position: absolute; right: 0; top: calc(100% + 4px); z-index: 20; min-width: 260px;
    background: var(--bg-elev); border: 1px solid var(--border-strong); border-radius: var(--r-lg); box-shadow: var(--shadow);
    padding: var(--sp-1);
  }
  .mi { display: flex; flex-direction: column; align-items: flex-start; gap: 0; width: 100%; text-align: left; background: transparent; border: 0; border-radius: var(--r); padding: 7px 10px; cursor: pointer; }
  label.mi { flex-direction: row; align-items: center; gap: var(--sp-2); }
  .mi:hover { background: var(--bg-hover); }
  .mi .sub { font-size: var(--fs-xs); color: var(--fg-faint); }
  .mi.on { color: var(--accent); }
  .grp { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; padding: 6px 10px; }
  .grp .lbl { font-size: var(--fs-sm); color: var(--fg-dim); margin-right: 4px; min-width: 44px; }
  .chipb { font-size: var(--fs-xs); padding: 1px 9px; border-radius: var(--r-pill); background: transparent; color: var(--fg-dim); }
  .chipb.on { background: var(--accent-soft); color: var(--accent); border-color: color-mix(in srgb, var(--accent) 45%, var(--border-strong)); font-weight: 600; }
  .draftb { flex: none; font-size: 11px; font-weight: 600; color: var(--fg-faint); border: 1px solid var(--border-strong); border-radius: var(--r-pill); padding: 0 6px; line-height: 15px; }
  .sep { height: 1px; background: var(--border); margin: var(--sp-1) 0; }
  .tip { padding: 4px 10px 6px; font-size: var(--fs-xs); color: var(--fg-faint); }

  .syncbar { padding: 0 var(--sp-2) var(--sp-2); }
  .seg { display: flex; margin: 0 var(--sp-2) var(--sp-2); padding: 2px; background: var(--bg-sunk); border-radius: var(--r); gap: 2px; }
  .seg button { flex: 1; border: 0; background: transparent; padding: 2px 6px; font-size: var(--fs-sm); color: var(--fg-dim); border-radius: var(--r-sm); }
  .seg button.active { background: var(--bg-elev); color: var(--fg); font-weight: 600; box-shadow: 0 0 0 1px var(--border); }
  .crumb { display: flex; justify-content: space-between; padding: 0 var(--sp-3) var(--sp-2); color: var(--fg-dim); font-size: var(--fs-sm); }
  .link { background: none; border: 0; color: var(--accent); text-decoration: underline; cursor: pointer; padding: 0; font: inherit; }

  /* rows */
  .scroll { flex: 1; overflow-y: auto; overflow-anchor: none; padding-bottom: var(--sp-5); position: relative; }
  .newabove {
    position: sticky; top: 36px; z-index: 4; display: block; margin: 0 auto; border-radius: var(--r-pill);
    background: var(--accent); color: var(--accent-fg); border-color: var(--accent); font-size: var(--fs-xs); padding: 1px 12px; box-shadow: var(--shadow);
  }
  .sec {
    position: sticky; top: 0; z-index: 3; height: 30px;
    display: flex; justify-content: space-between; align-items: flex-end;
    padding: 0 var(--sp-3) 4px 14px; font-size: var(--fs-xs); font-weight: 650; color: var(--fg-dim);
    background: var(--bg); border-bottom: 1px solid var(--border);
  }
  .count { font-weight: 500; color: var(--fg-faint); font-variant-numeric: tabular-nums; }
  .un { color: var(--accent); margin-right: var(--sp-2); font-weight: 600; }
  .row {
    display: flex; flex-direction: column; justify-content: center; gap: 1px; width: 100%; height: 56px; text-align: left;
    background: transparent; border: 0; border-bottom: 1px solid var(--border); border-radius: 0;
    padding: 0 var(--sp-3) 0 14px; cursor: pointer; color: inherit; position: relative; contain: layout style;
  }
  .row::before { content: ''; position: absolute; left: 0; top: 0; bottom: 0; width: 3px; background: transparent; }
  .row:hover { background: var(--bg-hover); }
  .row.open { background: var(--bg-sel); }
  .row.open::before { background: var(--accent); }
  .row.cursor { box-shadow: inset 0 0 0 2px var(--accent); }
  .row:disabled { opacity: 0.6; cursor: default; }
  .l1, .l2 { display: flex; align-items: center; gap: var(--sp-2); min-width: 0; width: 100%; text-align: left; }
  .title { flex: 1; min-width: 0; font-size: var(--fs-base); font-weight: 520; color: var(--fg); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .title.unseen { font-weight: 700; }
  .dot { flex: none; width: 7px; height: 7px; border-radius: 50%; background: var(--accent); margin-left: -11px; margin-right: 4px; }
  .age { flex: none; font-size: var(--fs-xs); color: var(--fg-faint); font-variant-numeric: tabular-nums; }
  .meta { flex: 1; min-width: 0; font-size: var(--fs-sm); color: var(--fg-dim); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .sig { flex: none; max-width: 55%; display: inline-flex; align-items: center; gap: 5px; font-size: var(--fs-xs); font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .sig i { flex: none; width: 6px; height: 6px; border-radius: 50%; background: currentColor; }
  .sig i.live { animation: pulse 1.2s ease-in-out infinite; }
  .subw { flex: none; display: inline-flex; align-items: center; gap: 4px; font-size: var(--fs-xs); font-weight: 600; color: var(--accent); background: var(--accent-soft); border-radius: var(--r-pill); padding: 0 7px; line-height: 16px; white-space: nowrap; }
  .subw i { width: 5px; height: 5px; border-radius: 50%; background: currentColor; animation: pulse 1.2s ease-in-out infinite; }
  .sig .more { font-weight: 500; color: var(--fg-faint); margin-left: 1px; }
  .sig.err { color: var(--err); } .sig.warn { color: var(--warn); } .sig.ok { color: var(--ok); }
  .sig.info { color: var(--accent); } .sig.dim { color: var(--fg-faint); font-weight: 500; }
  /* a session open on a PR row: a quiet pill next to the PR's own signal */
  .sess { flex: none; max-width: 40%; display: inline-flex; align-items: center; gap: 4px; font-size: var(--fs-xs); white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
    padding: 0 6px; border-radius: var(--r-pill); background: var(--bg-sunk); color: var(--fg-dim); line-height: 16px; }
  .sess i { flex: none; width: 5px; height: 5px; border-radius: 50%; background: currentColor; }
  .sess i.live { animation: pulse 1.2s ease-in-out infinite; }
  .sess.info { color: var(--accent); } .sess.warn { color: var(--warn); } .sess.err { color: var(--err); }
  @keyframes pulse { 50% { opacity: 0.3; } }

  .empty { padding: var(--sp-5) var(--sp-4); color: var(--fg-dim); }
  .empty p { margin: 0 0 var(--sp-2); }
  .empty .lead { font-size: var(--fs-md); color: var(--fg); }
  .empty .hint { font-size: var(--fs-sm); color: var(--fg-faint); max-width: 34ch; }
  .empty code { background: var(--bg-sunk); padding: 0 4px; border-radius: var(--r-sm); }
</style>
