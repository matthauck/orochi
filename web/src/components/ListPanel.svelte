<script lang="ts">
  import { tick } from 'svelte';
  import {
    currentRoute, cursorIndex, items, navigate, openPalette, setPrSort, prefetchFor, sections, isCollapsed, collapseActive, toggleSection, setCursor, setCursorKey, setListMode, setPrTable, setShowSnoozed, store,
    toggleGroupByRepo, toggleShowArchived, toggleSubtasks, setTaskSort, subtasksFolded, foldSubtasks, ui, ensureArchivedTasks, archiveTask, finishing, unarchiveTask, listedSubagents, setSubTreeDone, subTree, subTreeOpen, toggleSubTree,
    setTaskParent,
  } from '../lib/app.svelte';
  import { canDropTask } from '../lib/taskdrag';
  import SubagentTree from './SubagentTree.svelte';
  import { swipeRow } from '../lib/swipe';
  import { relTime } from '../lib/format';
  import { inboxEmptyState } from '../lib/inboxempty';
  import { activeHost, draftMode, INBOX_COLLAPSIBLE, PR_SORT_LABEL, PR_SORTS, TASK_SORT_LABEL, TASK_SORTS, parseFilter, rowTitle, setTerm, TASK_IS_VALUES, trackSeenRows, emptySeenRows, wantsArchived, type ListMode } from '../lib/lists';
  import { applySuggestion, suggestData, suggestFilter, type Suggestion } from '../lib/filtersuggest';
  import { indexForKey, isOpenRow, openTarget } from '../lib/nav';
  import { isQuestionTool } from '../lib/questions';
  import { prSignal, taskSignal, type Signal } from '../lib/rowsignal';
  import { prSessionBadge } from '../lib/prtasks';
  import RefreshButton from './RefreshButton.svelte';
  import { isSnoozed } from '../lib/snooze';

  // Primary navigation: three lists. Ignoring, grouping by repo and the snooze/done/archive
  // filters live in the View menu (and the palette), not in the nav.
  type Primary = 'inbox' | 'prs' | 'tasks';
  const primary: Array<[Primary, string]> = [['inbox', 'Inbox'], ['prs', 'PRs'], ['tasks', 'Tasks']];
  /** The unopened-review-requests report belongs to no tab. */
  const group = $derived<Primary | null>(ui.listMode === 'ignoring' ? null : (ui.listMode as Primary));
  const counts = $derived.by(() => ({
    inbox: store.inbox.filter((i) => !i.snoozed_until && !i.draft).length,
    prs: Object.values(store.prs).filter((p) => p.state === 'open' && !(p.snoozed || isSnoozed(p, ui.now))).length,
    tasks: Object.values(store.tasks).filter((t) => !t.done_at && !t.archived_at).length,
  }));
  /** Counts that mean "waiting on you" are emphasised; the others are just totals. */
  const urgent: Record<Primary, boolean> = { inbox: true, prs: false, tasks: false };

  const emptyInbox = $derived(inboxEmptyState({ loaded: ui.loaded, conn: ui.conn, forges: store.forge }));
  const filtering = $derived(!!ui.filter.trim());
  const hasTerms = $derived(parseFilter(ui.filter).terms.length > 0);
  const prMode = $derived(ui.listMode === 'inbox' || ui.listMode === 'prs');
  const report = $derived(ui.listMode === 'ignoring');
  // Every row of each section (counts), and the rows drawn: those under a folded task are left out.
  const allSecs = $derived(sections());
  const secs = $derived(foldSubtasks(allSecs));
  const flat = $derived(items());
  const route = $derived(currentRoute());
  const cur = $derived(cursorIndex(flat));
  const cursorRowKey = $derived(cur >= 0 ? flat[cur].key : null);

  function goPrimary(p: Primary) {
    setListMode(p);
  }

  // `is:archived` lists archived tasks: fetch them when the filter asks.
  $effect(() => {
    if (wantsArchived(ui.filter)) void ensureArchivedTasks();
  });

  // Warm the caches for the row the cursor rests on (debounced), so opening it is instant.
  $effect(() => {
    const it = cur >= 0 ? flat[cur] : null;
    if (it && ui.focus === 'list') prefetchFor(it);
  });

  // ---- the cursor follows its row, and is committed so a vanished row hands over to its neighbour ----
  $effect(() => {
    if (cur >= 0 && flat[cur] && (ui.cursorKey !== flat[cur].key || ui.cursorAt !== cur)) setCursorKey(flat[cur].key, cur);
  });

  // ---- drag a task onto another to group it there, or onto the top strip to ungroup it ----
  // Pointer events, not HTML5 drag and drop: a row is a <button>, and Firefox and WebKit (the
  // macOS app) never start a native drag from one. Mouse and pen only; touch keeps swipe.
  let dragId = $state<string | null>(null);
  /** The task id under the pointer that would take the drop; `''` = the top-level strip. */
  let dropOn = $state<string | null>(null);
  /** A press on a task row that becomes a drag once it moves past `DRAG_SLOP`. */
  let press: { id: string; pointer: number; x: number; y: number } | null = null;
  const DRAG_SLOP = 6;

  function pressRow(e: PointerEvent, id: string) {
    if (e.pointerType === 'touch' || e.button !== 0 || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
    press = { id, pointer: e.pointerId, x: e.clientX, y: e.clientY };
    window.addEventListener('pointermove', dragMove, true);
    window.addEventListener('pointerup', dragUp, true);
    window.addEventListener('pointercancel', dragCancel, true);
    window.addEventListener('keydown', dragKey, true);
  }
  /** The drop target under (x, y): a task id, `''` for the top strip, `null` for none. */
  function targetAt(x: number, y: number): string | null {
    const el = document.elementFromPoint(x, y)?.closest<HTMLElement>('[data-drop-task], [data-drop-top]');
    if (!el) return null;
    const target = el.dataset.dropTask ?? null;
    return dragId && canDropTask(store.tasks, dragId, target) ? (target ?? '') : null;
  }
  function dragMove(e: PointerEvent) {
    if (!press || e.pointerId !== press.pointer) return;
    if (!dragId) {
      if (Math.hypot(e.clientX - press.x, e.clientY - press.y) < DRAG_SLOP) return;
      dragId = press.id;
      document.body.classList.add('task-dragging');
      window.getSelection()?.removeAllRanges();
    }
    e.preventDefault();
    dropOn = targetAt(e.clientX, e.clientY);
  }
  function dragUp(e: PointerEvent) {
    if (!press || e.pointerId !== press.pointer) return;
    const id = dragId;
    const target = id ? targetAt(e.clientX, e.clientY) : null;
    dragEnd();
    if (!id) return;
    // The release ends a drag, not a click: swallow the click it makes (it follows at once).
    window.addEventListener('click', swallowClick, true);
    setTimeout(() => window.removeEventListener('click', swallowClick, true), 0);
    if (target !== null) void setTaskParent(id, target === '' ? null : target);
  }
  function swallowClick(e: MouseEvent) {
    e.stopPropagation();
    e.preventDefault();
    window.removeEventListener('click', swallowClick, true);
  }
  function dragCancel(e: PointerEvent) {
    if (press && e.pointerId === press.pointer) dragEnd();
  }
  function dragKey(e: KeyboardEvent) {
    if (e.key === 'Escape' && dragId) {
      e.preventDefault();
      e.stopPropagation();
      dragEnd();
    }
  }
  function dragEnd() {
    press = null;
    dragId = null;
    dropOn = null;
    document.body.classList.remove('task-dragging');
    window.removeEventListener('pointermove', dragMove, true);
    window.removeEventListener('pointerup', dragUp, true);
    window.removeEventListener('pointercancel', dragCancel, true);
    window.removeEventListener('keydown', dragKey, true);
  }
  $effect(() => dragEnd);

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
  // Every task / PR this list view has rendered: "New items above" is only for a logically new row,
  // never one that was re-keyed, flapped out and back, or merely hidden by a filter (lists.ts).
  let seen = emptySeenRows();
  const viewSig = $derived(
    JSON.stringify([ui.listMode, ui.filter.trim(), ui.prSort, ui.taskSort, ui.prColSort, ui.showSnoozed, ui.showArchived, ui.groupRepo, ui.collapsedSecs, ui.inboxCollapsed]),
  );
  $effect(() => {
    const rows = flat;
    const a = anchor;
    anchor = null;
    let shiftedBy: string | null = null;
    const el = a && scroller ? rowEl(a.key) : null;
    if (a && el && scroller) {
      const delta = el.getBoundingClientRect().top - a.top;
      // At the very top (and not aiming at a row with the mouse) let new rows push in, in view.
      if (Math.abs(delta) > 0.5 && !(scroller.scrollTop < 4 && !hoverKey)) {
        scroller.scrollTop += delta;
        // Not when a row merely grew, moved or a group header appeared: only for a row that is new.
        if (delta > 0) shiftedBy = a.key;
      }
    }
    const r = trackSeenRows(seen, ui.listMode, viewSig, rows, shiftedBy);
    seen = r.seen;
    if (r.newAbove) newAbove = true;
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

  // ---- filter autocomplete ----
  let filterEl: HTMLInputElement | undefined = $state();
  let caret = $state(0);
  let acOff = $state(false); // Esc closes the dropdown until the next edit
  let acSel = $state(0);
  let acFocus = $state(false);
  const acData = $derived({
    ...suggestData(store.prs, store.repos, store.forge.filter((f) => f.enabled).map((f) => f.host)),
    keys: prMode || report ? undefined : ['host', 'is'],
    isValues: prMode || report ? undefined : TASK_IS_VALUES,
  });
  const ac = $derived(acFocus && !acOff ? suggestFilter(ui.filter, caret, acData) : null);
  $effect(() => {
    ac;
    acSel = 0;
  });
  function syncCaret() {
    caret = filterEl?.selectionStart ?? ui.filter.length;
  }
  function acAccept(pick: Suggestion | undefined) {
    if (!ac || !pick) return;
    const r = applySuggestion(ui.filter, ac, pick);
    ui.filter = r.text;
    caret = r.caret;
    acOff = false;
    void tick().then(() => filterEl?.setSelectionRange(r.caret, r.caret));
  }
  function filterKey(e: KeyboardEvent) {
    const el = e.target as HTMLElement;
    if (ac) {
      const n = ac.items.length;
      if (e.key === 'ArrowDown' || (e.ctrlKey && e.key === 'n')) { e.preventDefault(); acSel = (acSel + 1) % n; return; }
      if (e.key === 'ArrowUp' || (e.ctrlKey && e.key === 'p')) { e.preventDefault(); acSel = (acSel + n - 1) % n; return; }
      if ((e.key === 'Tab' && !e.shiftKey) || e.key === 'Enter') { e.preventDefault(); acAccept(ac.items[acSel]); return; }
      if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); acOff = true; return; }
    }
    if (e.key === 'Escape') { ui.filter = ''; el.blur(); e.stopPropagation(); }
    if (e.key === 'Enter') el.blur();
  }

  // ---- view menu ----
  let menuOpen = $state(false);
  let menuBtn: HTMLButtonElement | undefined = $state();
  const hosts = $derived([...new Set(store.forge.filter((f) => f.enabled).map((f) => f.host.toLowerCase()))]);
  // The inbox hides drafts unless the filter says `is:draft`, so there "no term" means hide.
  const inboxDrafts = $derived(ui.listMode === 'inbox');
  const dMode = $derived.by(() => {
    const m = draftMode(ui.filter);
    return inboxDrafts && m === 'show' ? 'hide' : m;
  });
  const draftChoices = $derived<Array<[string, string]>>(inboxDrafts ? [['hide', 'Hide'], ['only', 'Only']] : [['show', 'Show'], ['hide', 'Hide'], ['only', 'Only']]);
  const curHost = $derived(activeHost(ui.filter));
  function setDrafts(m: 'show' | 'hide' | 'only') {
    // In the inbox hiding is the default: no term rather than `-is:draft`.
    ui.filter = setTerm(ui.filter, 'is', 'draft', m === 'only' ? 'pos' : m === 'hide' && !inboxDrafts ? 'neg' : null);
  }
  function setHost(h: string | null) {
    const rest = ui.filter.trim().split(/\s+/).filter((w) => w && !/^-?host:/i.test(w)).join(' ');
    ui.filter = h ? `${rest} host:${h}`.trim() : rest;
  }
  const SORT_SHORT: Record<string, string> = { default: 'Smart', newest: 'Newest', oldest: 'Oldest' };
  const menuDirty = $derived(prMode ? ui.showSnoozed || ui.prSort !== 'default' : ui.showArchived || ui.taskSort !== 'created');
  function moreInPalette() {
    closeMenu();
    openPalette('all', 'view:');
  }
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
  function open(it: (typeof flat)[number]) {
    const r = openTarget(it);
    if (!r) return;
    setCursor(indexForKey(flat, it.key));
    navigate(r);
  }

  // Swipe left on a task row (touch): archive it, or unarchive an archived one.
  function swipeTask(it: (typeof flat)[number]) {
    const t = it.task ? (store.tasks[it.task.id] ?? it.task) : null;
    if (t) void (t.archived_at ? unarchiveTask(t.id) : archiveTask(t.id));
  }

  const teamSec = (id: string) => (ui.listMode === 'inbox' ? INBOX_COLLAPSIBLE.includes(id) : collapseActive() && id !== 'all');
  function metaOf(it: (typeof flat)[number]): string {
    const t = it.task, ib = it.inbox, p = it.prView;
    if (it.pr) {
      const teams = ib?.teams?.length ? ` · ${ib.teams.map((x) => `team/${x}`).join(' ')}` : '';
      return `${it.pr.repo}#${it.pr.number}${ib?.author ?? p?.author ? ` · @${ib?.author ?? p?.author}` : ''}${teams}`;
    }
    if (t && t.pr_number) return [`${t.kind === 'review' ? 'review of' : 'PR'} ${t.repo_name}#${t.pr_number}`, t.branch].filter(Boolean).join(' · ');
    if (t) return [t.repo_name, t.branch].filter(Boolean).join(' · ');
    return '';
  }
  function signalOf(it: (typeof flat)[number]): Signal | null {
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
    <div class="fwrap">
      <input type="text" data-filter aria-label="Filter list" placeholder={prMode ? (ui.listMode === 'inbox' ? 'Filter…  is:failing is:draft host:ghe' : 'Filter…  is:failing -is:draft host:ghe') : 'Filter…  is:archived is:others host:github.com'} bind:value={ui.filter} bind:this={filterEl}
        role="combobox" aria-expanded={!!ac} aria-controls="filter-ac" aria-autocomplete="list" aria-activedescendant={ac ? `filter-ac-${acSel}` : undefined} autocomplete="off" spellcheck="false"
        title={prMode ? 'Free text, plus: is:failing|passing|pending|approved|changes|draft|unseen|new|ready|conflicts|review|mine|snoozed|muted|watched|open|closed|merged, author:, repo:, label:, role:, host:. Prefix with - to negate (-is:draft hides drafts; the inbox hides them unless is:draft). Tab completes.' : '/ to focus. is:archived (or is:archive) lists archived tasks, is:mine / is:others your own work or work on others\' PRs, host: the repo remote host (host:github.com). Prefix with - to negate.'}
        oninput={() => { acOff = false; syncCaret(); }} onkeyup={syncCaret} onclick={syncCaret}
        onfocus={() => { acFocus = true; syncCaret(); }} onblur={() => (acFocus = false)}
        onkeydown={filterKey} />
      {#if ac}
        <div class="ac" id="filter-ac" role="listbox" aria-label="Filter suggestions">
          {#each ac.items as it, i}
            <!-- svelte-ignore a11y_click_events_have_key_events -->
            <div class="aci" id="filter-ac-{i}" role="option" tabindex="-1" aria-selected={i === acSel} class:sel={i === acSel}
              onmousedown={(e) => { e.preventDefault(); acAccept(it); }} onmousemove={() => (acSel = i)}>
              <span class="acl">{it.label}</span>{#if it.hint}<span class="ach">{it.hint}</span>{/if}
            </div>
          {/each}
          <div class="acf"><kbd>tab</kbd> accept <kbd>↑↓</kbd> move <kbd>esc</kbd></div>
        </div>
      {/if}
    </div>
    <div class="menuwrap">
      <button class="menu-btn" class:dirty={menuDirty} bind:this={menuBtn} aria-haspopup="menu" aria-expanded={menuOpen} onclick={() => (menuOpen = !menuOpen)} title="View options">
        View<span class="caret" aria-hidden="true">▾</span>
      </button>
      {#if menuOpen}
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div class="scrim" onmousedown={() => closeMenu()}></div>
        <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
        <div class="menu" role="group" aria-label="View options" onkeydown={onMenuKey}>
          {#snippet hostRow()}
            {#if hosts.length > 1}
              <div class="opt" role="group" aria-label="Host"><span class="olbl">Host</span>
                <span class="seg">
                  <button class="sb" class:on={!curHost} aria-pressed={!curHost} onclick={() => setHost(null)}>Any</button>
                  {#each hosts as h}
                    <button class="sb" class:on={curHost === h} aria-pressed={curHost === h} onclick={() => setHost(h)}>{h}</button>
                  {/each}
                </span>
              </div>
            {/if}
          {/snippet}
          {#snippet draftsRow()}
            <div class="opt" role="group" aria-label="Draft PRs"><span class="olbl">Drafts</span>
              <span class="seg">
                {#each draftChoices as [m, l]}
                  <button class="sb" class:on={dMode === m} aria-pressed={dMode === m} onclick={() => setDrafts(m as 'show' | 'hide' | 'only')}>{l}</button>
                {/each}
              </span>
            </div>
          {/snippet}
          {#if report}
            <div class="note">Open review requests of yours that you have not looked at since they were requested, oldest first.</div>
            <div class="sep"></div>
            {@render draftsRow()}
            {@render hostRow()}
            <div class="sep"></div>
            <button class="mi on" onclick={() => { setListMode('inbox'); closeMenu(); }}>Back to inbox</button>
          {:else if prMode}
            <label class="mi"><input type="checkbox" checked={ui.showSnoozed} onchange={() => setShowSnoozed(!ui.showSnoozed)} /> Show snoozed and muted</label>
            {#if ui.listMode === 'prs'}
              <label class="mi"><input type="checkbox" checked={ui.prTable} onchange={() => setPrTable(!ui.prTable)} /> PR table in the main pane</label>
              <label class="mi"><input type="checkbox" checked={ui.groupRepo.prs} onchange={toggleGroupByRepo} /> Group by repo</label>
            {/if}
            <div class="sep"></div>
            <div class="opt" role="group" aria-label="Order"><span class="olbl">Order</span>
              <span class="seg">
                {#each PR_SORTS as o}
                  <button class="sb" class:on={ui.prSort === o} aria-pressed={ui.prSort === o} title={PR_SORT_LABEL[o]} onclick={() => setPrSort(o)}>{SORT_SHORT[o]}</button>
                {/each}
              </span>
            </div>
            {@render draftsRow()}
            {@render hostRow()}
            <div class="sep"></div>
            <button class="mi" onclick={() => { setListMode('ignoring'); closeMenu(); }}>
              Unopened review requests<span class="sub">review requests of yours you have not looked at</span>
            </button>
          {:else}
            {@render hostRow()}
            {#if hosts.length > 1}<div class="sep"></div>{/if}
            <label class="mi"><input type="checkbox" checked={ui.showArchived} onchange={toggleShowArchived} /> Show archived tasks</label>
            {#if ui.listMode === 'tasks'}
              <label class="mi"><input type="checkbox" checked={ui.groupRepo.tasks} onchange={toggleGroupByRepo} /> Group by repo</label>
              <div class="opt" role="group" aria-label="Order"><span class="olbl">Order</span>
                <span class="seg">
                  {#each TASK_SORTS as o}
                    <button class="sb" class:on={ui.taskSort === o} aria-pressed={ui.taskSort === o} title={TASK_SORT_LABEL[o]} onclick={() => setTaskSort(o)}>{o === 'created' ? 'Created' : 'Activity'}</button>
                  {/each}
                </span>
              </div>
            {/if}
            <label class="mi"><input type="checkbox" checked={subTree.done} onchange={() => setSubTreeDone(!subTree.done)} /> Show finished subagents</label>
          {/if}
          <div class="sep"></div>
          <button class="tip" onclick={moreInPalette}>More in <kbd>⌘K</kbd>: type “view:”</button>
        </div>
      {/if}
    </div>
  </div>

  {#if prMode && store.forge.some((f) => f.enabled)}
    <div class="syncbar"><RefreshButton /></div>
  {/if}

  {#if ui.listMode === 'ignoring'}
    <div class="crumb"><span>Oldest request first</span> <button class="link" onclick={() => setListMode('inbox')}>Back to inbox</button></div>
  {/if}

  <div class="scroll" data-list-scroll bind:this={scroller} onscroll={onScroll} onmouseleave={() => (hoverKey = null)} role="presentation">
    {#if newAbove}
      <button class="newabove" onclick={toTop}>↑ New items above</button>
    {/if}
    {#if dragId && store.tasks[dragId]?.parent_id}
      <div class="droptop" class:over={dropOn === ''} role="region" aria-label="Drop here to move the task to the top level" data-drop-top>Drop here for top level</div>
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
            <p class="hint">The last sync with {emptyInbox.hosts.join(', ')} failed{emptyInbox.error ? `: ${emptyInbox.error}` : ''}. Retry with Refresh.</p>
          {:else}
            <p class="lead"><strong>Inbox zero.</strong> Nothing needs you right now.</p>
            <p class="hint">{#if emptyInbox.prs}Review requests (yours, and your teams') and agents waiting on you land here. <kbd>g</kbd> <kbd>p</kbd> lists every open PR.{:else}Agents waiting on you land here. No forge is configured, so PRs aren't tracked (see the README).{/if}</p>
          {/if}
        {:else if ui.listMode === 'prs'}
          <p class="lead">No open pull requests mirrored yet.</p>
          <p class="hint">{store.forge.length ? 'Press Refresh to sync from the forge.' : 'No forge is configured; see the README.'}</p>
        {:else if ui.listMode === 'ignoring'}
          <p class="lead">No unopened review requests.</p><p class="hint">You have looked at every review request of yours.</p>
        {:else}
          <p class="lead">No tasks.</p><p class="hint">Press <kbd>n</kbd> to start one.</p>
        {/if}
      </div>
    {/if}
    {#each secs as s, si (s.id)}
      {@const total = allSecs[si]?.items.length ?? s.items.length}
      {@const unseenN = s.items.filter((i) => i.prView?.unseen).length}
      {#if teamSec(s.id)}
        {@const col = isCollapsed(s.id)}
        <button class="sec fold" aria-expanded={!col} onclick={() => toggleSection(s.id)} title={col ? 'Expand section' : 'Collapse section'}>
          <span><span class="chev" aria-hidden="true">{col ? '▸' : '▾'}</span> {s.label}</span><span class="count">{total}</span>
        </button>
      {:else}
        <div class="sec"><span>{s.label}</span><span class="count">{#if unseenN && prMode}<span class="un">{unseenN} new</span>{/if}{total}</span></div>
      {/if}
      {#each isCollapsed(s.id) ? [] : s.items as it (it.key)}
        {@const p = it.prView}
        {@const sig = signalOf(it)}
        {@const sess = it.pr ? prSessionBadge(it.prView, store.tasks) : null}
        {@const isOpen = isOpenRow(it, route)}
        {@const subs = it.task && listedSubagents(it.task).length ? it.task : null}
        {@const subsOpen = !!subs && subTreeOpen(subs)}
        {@const tid = it.task?.id ?? null}
        <div class="rw" class:child={!!it.depth} style:--depth={it.depth || null} role="listitem"
          class:dragging={!!tid && dragId === tid} class:dropover={!!tid && dropOn === tid}
          title={tid && dropOn === tid && dragId ? `Group “${store.tasks[dragId]?.title ?? ''}” under “${it.task?.title ?? ''}”` : undefined}
          data-drop-task={tid ?? undefined}
          onpointerdown={tid ? (e) => pressRow(e, tid) : undefined}>
        <button class="row" data-listrow class:cursor={cursorRowKey === it.key && ui.focus === 'list'} class:open={isOpen}
          class:archiving={!!tid && finishing[tid]} aria-busy={!!tid && finishing[tid]}
          data-key={it.key} data-cursor={cursorRowKey === it.key} aria-current={isOpen ? 'true' : undefined}
          disabled={!openTarget(it)}
          data-swipe-label={it.task?.archived_at ? 'Unarchive' : 'Archive'}
          use:swipeRow={{ enabled: !!it.task, onCommit: () => swipeTask(it) }}
          onmouseenter={() => { hoverKey = it.key; prefetchFor(it); }}
          onmouseleave={() => prefetchFor(null)}
          onclick={() => open(it)}>
          <span class="l1">
            {#if p?.unseen}<span class="dot" title="unseen activity"></span>{/if}
            <span class="title" class:unseen={p?.unseen} title={it.task?.title ?? it.inbox?.title ?? ''}>{rowTitle(it)}</span>
            {#if tid && it.kids && subtasksFolded(tid)}<span class="folded" title="{it.kids} subtask{it.kids === 1 ? '' : 's'} folded away">+{it.kids}</span>{/if}
            {#if p?.draft || it.inbox?.draft}<span class="draftb" title="Draft pull request">Draft</span>{/if}
            {#if tid && finishing[tid]}<span class="age">archiving…</span>{:else}<span class="age" title={it.since ?? ''}>{ageOf(it.since)}</span>{/if}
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
        {#if tid && it.kids && !filtering}
          {@const folded = subtasksFolded(tid)}
          <button class="disc fold" class:on={!folded} aria-expanded={!folded} onclick={() => toggleSubtasks(tid)}
            title={folded ? `Show ${it.kids} subtask${it.kids === 1 ? '' : 's'}` : `Hide ${it.kids} subtask${it.kids === 1 ? '' : 's'}`} aria-label={folded ? `Show subtasks of ${it.task?.title ?? ''}` : `Hide subtasks of ${it.task?.title ?? ''}`}><svg viewBox="0 0 16 16" aria-hidden="true"><path d="M5 6.5l3 3 3-3" /></svg></button>
        {/if}
        {#if subs}
          <button class="disc" class:on={subsOpen} aria-expanded={subsOpen} onclick={() => toggleSubTree(subs)}
            title={subsOpen ? 'Hide subagents' : 'Show subagents'} aria-label={subsOpen ? `Hide subagents of ${subs.title}` : `Show subagents of ${subs.title}`}><svg viewBox="0 0 16 16" aria-hidden="true"><path d="M6 4l4 4-4 4" /></svg></button>
          {#if subsOpen}<SubagentTree task={subs} />{/if}
        {/if}
        </div>
      {/each}
    {/each}
  </div>
</div>

<style>
  .panel { display: flex; flex-direction: column; height: 100%; min-height: 0; position: relative; }

  /* primary nav */
  .primary { display: flex; gap: 2px; padding: var(--sp-2) var(--sp-2) 0; box-shadow: 0 1px 0 var(--border); }
  .nav {
    flex: 1; display: inline-flex; align-items: center; justify-content: center; gap: 6px;
    background: transparent; border: 0; border-bottom: 2px solid transparent; border-radius: var(--r) var(--r) 0 0;
    padding: 6px 4px 7px; color: var(--fg-dim); font-weight: 500; white-space: nowrap;
    transition: background-color var(--ease), color var(--ease);
  }
  .nav:hover { background: var(--ctl); color: var(--fg-title); }
  .nav.active { color: var(--fg-title); border-bottom-color: var(--accent); font-weight: 650; }
  .cnt { font-size: var(--fs-xs); color: var(--fg-faint); font-variant-numeric: tabular-nums; font-weight: 500; }
  .cnt.urgent { background: var(--accent-soft); color: var(--accent); border-radius: var(--r-pill); padding: 0 7px; font-weight: 650; }

  .tools { display: flex; gap: var(--sp-2); padding: var(--sp-2); align-items: center; }
  .fwrap { flex: 1; min-width: 0; position: relative; }
  .fwrap input { width: 100%; }
  .ac { position: absolute; left: 0; right: 0; top: calc(100% + 4px); z-index: 21; background: var(--bg-elev); border: 1px solid var(--border); border-radius: var(--r-lg); box-shadow: var(--shadow); padding: var(--sp-1); }
  .aci { display: flex; align-items: baseline; gap: var(--sp-2); padding: 4px 10px; border-radius: var(--r); cursor: pointer; }
  .aci.sel { background: var(--bg-sel); box-shadow: inset 2px 0 0 var(--accent); }
  .acl { font-family: var(--mono, monospace); font-size: var(--fs-sm); color: var(--fg-title); }
  .ach { font-size: var(--fs-xs); color: var(--fg-faint); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .acf { padding: 4px 10px 2px; font-size: var(--fs-xs); color: var(--fg-faint); border-top: 1px solid var(--border); margin-top: 2px; white-space: nowrap; }
  .menuwrap { position: relative; }
  .menu-btn { display: inline-flex; align-items: center; gap: 4px; color: var(--fg-dim); white-space: nowrap; }
  .menu-btn.dirty { color: var(--accent); background: var(--accent-soft); }
  .caret { font-size: 10px; }
  .scrim { position: fixed; inset: 0; z-index: 19; }
  .menu {
    position: absolute; right: 0; top: calc(100% + 4px); z-index: 20; min-width: 320px; max-width: min(380px, 90vw);
    background: var(--bg-elev); border: 1px solid var(--border); border-radius: var(--r-lg); box-shadow: var(--shadow);
    padding: var(--sp-1);
  }
  .mi { display: flex; flex-direction: column; align-items: flex-start; gap: 0; width: 100%; text-align: left; background: transparent; border: 0; border-radius: var(--r); padding: 7px 10px; cursor: pointer; }
  label.mi { flex-direction: row; align-items: center; gap: var(--sp-2); }
  .mi:hover { background: var(--bg-hover); }
  .mi .sub { font-size: var(--fs-xs); color: var(--fg-faint); }
  .mi.on { color: var(--accent); }
  /* a labelled option: label on the left, a segmented control on the right */
  .opt { display: flex; align-items: center; gap: var(--sp-2); padding: 4px 10px; }
  .olbl { flex: none; width: 52px; font-size: var(--fs-base); color: var(--fg); }
  .seg { display: inline-flex; flex-wrap: wrap; background: var(--ctl); border-radius: var(--r); padding: 2px; gap: 2px; }
  .sb { white-space: nowrap; font-size: var(--fs-sm); padding: 2px 10px; border: 0; border-radius: calc(var(--r) - 2px); background: transparent; color: var(--fg-dim); }
  .sb:hover { color: var(--fg-title); }
  .sb.on { background: var(--bg-elev); color: var(--accent); font-weight: 600; box-shadow: var(--shadow-sm); }
  .note { padding: 6px 10px; max-width: 260px; font-size: var(--fs-sm); color: var(--fg-dim); }
  .draftb { flex: none; font-size: 11px; font-weight: 600; color: var(--fg-faint); border: 0; background: var(--ctl); border-radius: var(--r-pill); padding: 0 6px; line-height: 15px; }
  .sep { height: 1px; background: var(--border); margin: var(--sp-1) 0; }
  .tip { display: block; width: 100%; text-align: left; background: transparent; border: 0; border-radius: var(--r); padding: 6px 10px; font-size: var(--fs-xs); color: var(--fg-faint); cursor: pointer; }
  .tip:hover { background: var(--bg-hover); color: var(--fg-dim); }

  .syncbar { padding: 0 var(--sp-2) var(--sp-2); }
  .crumb { display: flex; justify-content: space-between; padding: 0 var(--sp-3) var(--sp-2); color: var(--fg-dim); font-size: var(--fs-sm); }
  .link { background: none; border: 0; color: var(--accent); text-decoration: underline; cursor: pointer; padding: 0; font: inherit; }

  /* rows */
  .scroll { flex: 1; overflow-y: auto; overflow-anchor: none; padding-bottom: var(--sp-5); position: relative; }
  .newabove {
    position: sticky; top: 36px; z-index: 4; display: block; margin: 0 auto; border-radius: var(--r-pill);
    background: var(--accent); color: var(--accent-fg); font-size: var(--fs-xs); padding: 1px 12px; box-shadow: var(--shadow-sm);
  }
  .sec {
    position: sticky; top: 0; z-index: 3; height: 30px;
    display: flex; justify-content: space-between; align-items: flex-end;
    padding: 0 var(--sp-3) 4px 14px; font-size: var(--fs-xs); font-weight: 600; color: var(--fg-faint); letter-spacing: 0.02em;
    background: var(--bg-panel);
  }
  button.sec.fold { width: 100%; border-radius: 0; border-width: 0; cursor: pointer; text-align: left; }
  button.sec.fold:hover { color: var(--fg-dim); background: var(--bg-panel); }
  .chev { display: inline-block; width: 1em; }
  .count { font-weight: 500; color: var(--fg-faint); font-variant-numeric: tabular-nums; }
  .un { color: var(--accent); margin-right: var(--sp-2); font-weight: 600; }
  .row {
    display: flex; flex-direction: column; justify-content: center; gap: 1px; width: 100%; height: 56px; text-align: left;
    background: transparent; border: 0; border-radius: 0;
    padding: 0 var(--sp-3) 0 14px; cursor: pointer; transition: background-color var(--ease); color: inherit; position: relative;
    content-visibility: auto; contain-intrinsic-size: auto 56px; /* off-screen rows skip style/layout/paint */
  }
  .rw { position: relative; }
  .rw.dragging { opacity: 0.5; }
  .rw.dropover { box-shadow: inset 0 0 0 2px var(--accent); background: var(--accent-soft); }
  .droptop {
    margin: var(--sp-2); padding: var(--sp-2); text-align: center; color: var(--fg-dim); font-size: var(--fs-xs);
    border: 1px dashed var(--border-strong); border-radius: var(--r);
  }
  :global(body.task-dragging), :global(body.task-dragging *) { cursor: grabbing !important; user-select: none; }
  .droptop.over { border-color: var(--accent); color: var(--accent); background: var(--accent-soft); }
  /* A task grouped under the one above it: indented, with a guide line down the group. */
  .rw.child .row { padding-left: calc(14px + var(--depth) * 14px); }
  .rw.child::after { content: ''; position: absolute; top: 0; bottom: 0; left: calc(6px + var(--depth) * 14px); width: 1px; background: var(--border-strong); pointer-events: none; }
  .rw.child .disc { left: calc(var(--depth) * 14px); }
  .disc { position: absolute; left: 0; top: 28px; width: 14px; height: 22px; padding: 0; border: 0; border-radius: 0 var(--r-sm) var(--r-sm) 0; background: transparent; color: var(--fg-faint); display: grid; place-items: center; cursor: pointer; }
  .disc:hover { color: var(--accent); background: var(--ctl); }
  .disc svg { width: 11px; height: 11px; fill: none; stroke: currentColor; stroke-width: 2; stroke-linecap: round; stroke-linejoin: round; transition: transform var(--ease); }
  .disc.on svg { transform: rotate(90deg); }
  /* Subtask fold: a chevron in a rounded square on the title line, in a wider gutter (the
     subagent disclosure lines up under it); accented while the subtasks are folded away. */
  .rw:has(> .disc.fold) .row { padding-left: 26px; }
  .rw.child:has(> .disc.fold) .row { padding-left: calc(26px + var(--depth) * 14px); }
  .rw:has(> .disc.fold) .disc { left: 4px; width: 18px; border-radius: var(--r-sm); }
  .rw.child:has(> .disc.fold) .disc { left: calc(4px + var(--depth) * 14px); }
  .disc.fold { top: 8px; height: 18px; color: var(--fg-dim); }
  .disc.fold svg { width: 14px; height: 14px; stroke-width: 2; transform: rotate(-90deg); }
  .disc.fold.on svg { transform: none; }
  .disc.fold:not(.on) { color: var(--accent); background: var(--accent-soft); }
  .folded { flex: none; font-size: var(--fs-xs); color: var(--accent); background: var(--accent-soft); border-radius: var(--r-pill); padding: 0 6px; font-variant-numeric: tabular-nums; }
  .row::before { content: ''; position: absolute; left: 0; top: 0; bottom: 0; width: 3px; background: transparent; }
  .row:hover { background: var(--ctl); }
  .row.open { background: var(--bg-sel); }
  .row.open::before { background: var(--accent); }
  .row.cursor { background: var(--ctl); box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--accent) 70%, transparent); }
  .row.cursor.open { background: var(--bg-sel); }
  .row:disabled { opacity: 0.6; cursor: default; }
  .row.archiving { opacity: 0.5; }
  /* swipe left (touch): a partial swipe leaves the Archive button showing, a long one archives at once */
  .row { touch-action: pan-y pinch-zoom; }
  .row:global(.swiping) { overflow: hidden; transition: none; }
  .row:global(.swiping) .l1, .row:global(.swiping) .l2 { transform: translateX(var(--swipe, 0px)); }
  .row:global(.swiping)::after {
    content: attr(data-swipe-label); position: absolute; top: 0; bottom: 0; right: 0; width: calc(-1 * var(--swipe, 0px));
    display: flex; align-items: center; justify-content: flex-end; padding: 0 18px; box-sizing: border-box; overflow: hidden;
    background: var(--accent); color: var(--accent-fg); font-size: var(--fs-sm); font-weight: 650; white-space: nowrap;
  }
  /* past the act-at-once point the label rides the leading edge: letting go archives */
  .row:global(.swiping.armed)::after { justify-content: flex-start; }
  .l1, .l2 { display: flex; align-items: center; gap: var(--sp-2); min-width: 0; width: 100%; text-align: left; }
  .title { flex: 1; min-width: 0; font-size: var(--fs-base); font-weight: 500; color: var(--fg-title); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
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
  .sig.info { color: var(--accent); } .sig.dim { color: var(--fg-faint); font-weight: 500; } .sig.merged { color: var(--merged); }
  /* a session open on a PR row: a quiet pill next to the PR's own signal */
  .sess { flex: none; max-width: 40%; display: inline-flex; align-items: center; gap: 4px; font-size: var(--fs-xs); white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
    padding: 0 6px; border-radius: var(--r-pill); background: var(--ctl); color: var(--fg-dim); line-height: 16px; }
  .sess i { flex: none; width: 5px; height: 5px; border-radius: 50%; background: currentColor; }
  .sess i.live { animation: pulse 1.2s ease-in-out infinite; }
  .sess.info { color: var(--accent); } .sess.warn { color: var(--warn); } .sess.err { color: var(--err); } .sess.merged { color: var(--merged); }
  @keyframes pulse { 50% { opacity: 0.3; } }

  .empty { padding: var(--sp-5) var(--sp-4); color: var(--fg-dim); }
  .empty p { margin: 0 0 var(--sp-2); }
  .empty .lead { font-size: var(--fs-md); color: var(--fg); }
  .empty .hint { font-size: var(--fs-sm); color: var(--fg-faint); max-width: 34ch; }
  .empty code { background: var(--ctl); padding: 0 4px; border-radius: var(--r-sm); }
  @media (max-width: 800px), (hover: none) and (pointer: coarse) {
    .fwrap input { min-height: 44px; }
  }
</style>
