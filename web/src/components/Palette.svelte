<script lang="ts">
  import { fitVisualViewport } from '../lib/viewport';
  import { isPageKey, pageRows } from '../lib/paging';
  import { onMount, tick } from 'svelte';
  import { ensureArchivedTasks, ensureTeams, forkTask, isWatched, items, liveDescendants, openPr, openTask, rewindTask, setPrWatch, setTaskParent, watchPrLink, startNewTask, store, tagsOf, toggleTag, ui, unarchiveAndOpen } from '../lib/app.svelte';
  import { isRewound, pointLabel, pointNumbers, points, pointWhen, rewindsOf } from '../lib/rewind';
  import { relTime } from '../lib/format';
  import { COMMANDS, fileCtl, inFileView, keysFor, runCommand } from '../lib/commands';
  import { collectPeople, personDetail } from '../lib/people';
  import { fuzzyFilterFields, highlightRuns } from '../lib/fuzzy';
  import { formatKeys } from '../lib/keymap';
  import type { PaletteScope } from '../lib/app.svelte';
  import { parsePrLink } from '../lib/prlink';
  import { parseFilter, prTermMatches, wantsClosedPrs } from '../lib/lists';
  import { applySuggestion, suggestData, suggestFilter, type Suggestion } from '../lib/filtersuggest';

  interface Entry {
    id?: string;
    kind: 'command' | 'task' | 'repo' | 'file' | 'pr' | 'person' | 'action';
    label: string;
    detail: string;
    keys?: string;
    /** Searchable fields; the best-matching one is highlighted. Default: [label, detail]. */
    fields?: string[];
    /** PR rows: the detail line is rendered as separately highlightable parts (fields = [title, ref, @login]). */
    pr?: { ref: string; login: string; extra: string };
    /** Run without closing the palette (person toggles). */
    keepOpen?: boolean;
    run: () => void;
  }

  let query = $state(ui.palette.query ?? '');
  let scope: PaletteScope = $state(ui.palette.scope);
  let sel = $state(0);
  /** `@` scope, second step: the person whose tags are being edited. */
  let person: string | null = $state(null);
  let input: HTMLInputElement | undefined = $state();
  let list: HTMLElement | undefined = $state();

  const commandEntries = $derived(
    COMMANDS.filter((c) => !c.hidden && (!c.when || c.when())).map(
      (c): Entry => ({
        id: c.id, kind: 'command', label: c.title, detail: c.category,
        keys: keysFor(c.id).map(formatKeys).join(' / ') || undefined,
        run: () => runCommand(c.id),
      }),
    ),
  );
  const taskEntries = $derived(
    Object.values(store.tasks).filter((t) => (t.archived_at ? ui.showArchived : !t.done_at)).sort((a, b) => (a.updated_at < b.updated_at ? 1 : -1)).map(
      (t): Entry => ({
        kind: 'task', label: t.archived_at ? `${t.title} (archived)` : t.title,
        detail: [t.repo_name, t.branch, t.pr_number ? `#${t.pr_number}` : null].filter(Boolean).join(' · '),
        run: () => openTask(t.id),
      }),
    ),
  );
  /** `archived` scope: archived tasks, most recently archived first; choosing one unarchives and opens it. */
  const archivedEntries = $derived(
    scope !== 'archived' ? [] : Object.values(store.tasks).filter((t) => t.archived_at).sort((a, b) => ((a.archived_at ?? '') < (b.archived_at ?? '') ? 1 : -1)).map(
      (t): Entry => ({
        kind: 'task', label: t.title,
        detail: [t.repo_name, t.branch, t.pr_number ? `#${t.pr_number}` : null, `archived ${relTime(t.archived_at, ui.now || Date.now())}`].filter(Boolean).join(' · '),
        fields: [t.title, [t.repo_name, t.branch, t.pr_number ? `#${t.pr_number}` : null].filter(Boolean).join(' · ')],
        run: () => void unarchiveAndOpen(t.id),
      }),
    ),
  );
  /** `rewind` / `fork` scopes: the open task's messages, newest first (fork also offers "from now" and rewound ones). */
  const pointEntries = $derived.by((): Entry[] => {
    const tid = ui.taskId;
    if ((scope !== 'rewind' && scope !== 'fork') || !tid) return [];
    const fork = scope === 'fork';
    const entries = store.transcripts[tid];
    const num = pointNumbers(entries);
    const rw = rewindsOf(entries);
    const now = ui.now || Date.now();
    const msgs = points(entries, !fork).map((e): Entry => ({
      kind: 'action', label: pointLabel(e.text),
      detail: `#${num.get(e.seq) ?? '?'} · ${pointWhen(e.ts, now)}${isRewound(e.seq, rw) ? ' · rewound' : ''}`,
      fields: [e.text],
      run: () => void (fork ? forkTask(tid, e.seq) : rewindTask(tid, e.seq, 'both')),
    }));
    return fork ? [{ kind: 'action', label: 'From now', detail: 'the whole conversation and the current files', run: () => void forkTask(tid) }, ...msgs] : msgs;
  });
  /** `parent` scope: tasks the open task can be grouped under (not itself or one under it), or the top level. */
  const parentEntries = $derived.by((): Entry[] => {
    const tid = ui.taskId;
    const cur = tid ? store.tasks[tid] : null;
    if (scope !== 'parent' || !cur) return [];
    const below = new Set([cur.id, ...liveDescendants(cur.id).map((t) => t.id)]);
    const tasks = Object.values(store.tasks)
      .filter((t) => !t.archived_at && !below.has(t.id))
      .sort((a, b) => (a.repo_id === cur.repo_id) !== (b.repo_id === cur.repo_id) ? (a.repo_id === cur.repo_id ? -1 : 1) : a.updated_at < b.updated_at ? 1 : -1)
      .map((t): Entry => ({
        kind: 'task', label: t.id === cur.parent_id ? `${t.title} (current)` : t.title,
        detail: [t.repo_name, t.branch, t.pr_number ? `#${t.pr_number}` : null].filter(Boolean).join(' · '),
        fields: [t.title, [t.repo_name, t.branch].filter(Boolean).join(' · ')],
        run: () => void setTaskParent(cur.id, t.id),
      }));
    const top: Entry[] = cur.parent_id ? [{ kind: 'action', label: 'Top level', detail: 'not grouped under any task', run: () => void setTaskParent(cur.id, null) }] : [];
    return [...top, ...tasks];
  });
  const repoEntries = $derived(
    store.repos.map((r): Entry => ({ kind: 'repo', label: r.full_name ?? r.name, detail: 'new task in repo', run: () => startNewTask(r.id) })),
  );
  // The files of whichever diff is showing (task Diff tab or PR Files tab; both publish them in `ui.diffFiles`).
  const fileEntries = $derived(
    inFileView()
      ? ui.diffFiles.map((p): Entry => ({
          kind: 'file', label: p, detail: 'jump in diff', fields: [p],
          run: () => fileCtl()?.scrollToFile?.(p),
        }))
      : [],
  );
  /** Empty query, all-scope: pages and New task first, then whatever applies here, then the rest. */
  const TOP = ['view.inbox', 'view.tasks', 'view.prs', 'view.repos', 'view.forge', 'rules.open', 'task.new'];
  const topCommands = $derived.by(() => {
    const top = TOP.map((id) => commandEntries.find((e) => e.id === id)).filter((e): e is Entry => !!e);
    const ctx = COMMANDS.filter((c) => c.when && !TOP.includes(c.id)).map((c) => commandEntries.find((e) => e.id === c.id)).filter((e): e is Entry => !!e);
    const seen = new Set([...top, ...ctx]);
    return [...top, ...ctx, ...commandEntries.filter((e) => !seen.has(e))];
  });

  /** PR finder: the list's filter terms work here too (`is:merged author:x`); the rest is fuzzy text. */
  const prQuery = $derived(parseFilter(scope === 'prs' ? query : ''));
  const prEntries = $derived(
    Object.values(store.prs)
      .filter((p) => (wantsClosedPrs(prQuery) || p.state === 'open') && prQuery.terms.every((t) => prTermMatches(p, t, ui.now || Date.now())))
      .sort((a, b) => (a.last_activity < b.last_activity ? 1 : -1))
      .map((p): Entry => ({
        kind: 'pr', label: p.title,
        detail: '',
        fields: [p.title, `${p.owner}/${p.repo}#${p.number}`, `@${p.author}`],
        pr: { ref: `${p.owner}/${p.repo}#${p.number}`, login: `@${p.author}`, extra: p.state !== 'open' ? p.state : p.group ? p.group.replace('_', ' ') : '' },
        run: () => openPr(p),
      })),
  );
  const peopleEntries = $derived(
    collectPeople(store.prs, store.prDetail, store.people, ui.now || Date.now(), store.teams).map((r): Entry => ({
      kind: 'person', label: `@${r.login}`, fields: [`@${r.login}`],
      detail: personDetail(r),
      keepOpen: true, run: () => { person = r.login; query = ''; },
    })),
  );
  const personActions = $derived.by((): Entry[] => {
    if (!person) return [];
    const login = person;
    const cur = tagsOf(login);
    return (['watch', 'mute', 'priority'] as const).map((t): Entry => ({
      kind: 'action', label: `${cur.includes(t) ? 'Remove' : 'Add'} ${t}`, detail: `@${login}${cur.includes(t) ? ' (currently on)' : ''}`,
      keepOpen: true, run: () => void toggleTag(login, t),
    }));
  });

  /** A pasted PR link (or `owner/repo#n`): open it when orochi has it, and offer to watch it. */
  const linkEntries = $derived.by((): Entry[] => {
    if (scope !== 'all' && scope !== 'prs') return [];
    const raw = query.trim();
    const l = parsePrLink(raw);
    if (!l) return [];
    const ref = `${l.owner}/${l.repo}#${l.number}`;
    const lc = (s: string) => s.toLowerCase();
    const have = Object.values(store.prs).find((p) => lc(p.owner) === lc(l.owner) && lc(p.repo) === lc(l.repo) && p.number === l.number);
    const out: Entry[] = [];
    if (have) out.push({ kind: 'pr', label: have.title, detail: `open ${ref}`, run: () => openPr(have) });
    if (!have) out.push({ kind: 'action', label: `Watch ${ref} for 30 days`, detail: 'fetch it from the forge and keep it in the PR list', run: () => void watchPrLink(raw) });
    else if (have.state === 'open' && !isWatched(have)) out.push({ kind: 'action', label: `Watch ${ref} for 30 days`, detail: 'keep it although no search lists it', run: () => void setPrWatch(have, true) });
    return out;
  });

  interface Row { e: Entry; field: number; indices: number[] }
  const fieldsOf = (e: Entry) => e.fields ?? [e.label, e.detail];
  const rank = (entries: Entry[], q: string, limit: number): Row[] =>
    fuzzyFilterFields(entries, q, fieldsOf, limit).map((r) => ({ e: r.item, field: r.match.field, indices: r.match.indices }));
  const plain = (entries: Entry[]): Row[] => entries.map((e) => ({ e, field: 0, indices: [] }));
  const results = $derived.by((): Row[] => {
    const links = plain(linkEntries);
    return links.length ? links : baseResults;
  });
  const baseResults = $derived.by((): Row[] => {
    const q = query.trim();
    switch (scope) {
      case 'commands': return rank(commandEntries, q, 80);
      case 'tasks': return rank(taskEntries, q, 80);
      case 'repos': return rank(repoEntries, q, 80);
      case 'files': return rank(fileEntries, q, 80);
      case 'prs': return rank(prEntries, prQuery.text, 80);
      case 'archived': return rank(archivedEntries, q, 80);
      case 'rewind': case 'fork': return q ? rank(pointEntries, q, 80) : plain(pointEntries);
      case 'parent': return q ? rank(parentEntries, q, 80) : plain(parentEntries);
      case 'people':
        return person ? plain(personActions) : rank(peopleEntries, q, 80);
      default: {
        if (!q) return plain([...topCommands.slice(0, 12), ...taskEntries.slice(0, 8), ...repoEntries.slice(0, 4)]);
        return rank([...commandEntries, ...taskEntries, ...repoEntries, ...prEntries], q, 60);
      }
    }
  });

  $effect(() => {
    results;
    sel = 0;
  });

  const scopeLabel: Record<PaletteScope, string> = {
    all: 'Search', commands: 'Commands', tasks: 'Tasks', repos: 'Repos', files: 'Files in diff', prs: 'PRs', people: 'People', archived: 'Unarchive', rewind: 'Rewind', fork: 'Fork', parent: 'Group under',
  };

  // ---- `#` scope: autocomplete filter terms (`is:`, `author:`, ...) like the list filter. Tab accepts
  // (Enter still opens the selected PR, so free text is never rewritten by accident). ----
  let caret = $state(0);
  let acOff = $state(false);
  let acSel = $state(0);
  const acData = $derived(scope === 'prs' ? suggestData(store.prs, store.repos, store.forge.filter((f) => f.enabled).map((f) => f.host)) : null);
  const ac = $derived(acData && !acOff ? suggestFilter(query, caret, acData, 6) : null);
  $effect(() => {
    ac;
    acSel = 0;
  });
  function syncCaret() {
    caret = input?.selectionStart ?? query.length;
  }
  function acAccept(pick: Suggestion | undefined) {
    if (!ac || !pick) return;
    const r = applySuggestion(query, ac, pick);
    query = r.text;
    caret = r.caret;
    acOff = false;
    void tick().then(() => { input?.focus(); input?.setSelectionRange(r.caret, r.caret); });
  }

  function close() { ui.palette.open = false; }
  function choose(e: Entry | undefined) {
    if (!e) return;
    if (e.keepOpen) {
      e.run();
      return;
    }
    close();
    // Run after the modal unmounts so focus-sensitive commands (composer) work.
    setTimeout(() => e.run(), 0);
  }
  function oninput() {
    acOff = false;
    syncCaret();
    if (scope === 'all' && query.length > 0) {
      const m: Record<string, PaletteScope> = { '>': 'commands', '/': 'files', '#': 'prs', '@': 'people' };
      if (m[query[0]] && (query[0] !== '/' || inFileView())) {
        scope = m[query[0]];
        query = query.slice(1).trimStart();
      }
    }
  }
  function onkeydown(e: KeyboardEvent) {
    if (ac) {
      const n = ac.items.length;
      if (e.key === 'Tab' && !e.shiftKey) { e.preventDefault(); acAccept(ac.items[acSel]); return; }
      if (e.key === 'Tab' && e.shiftKey) { e.preventDefault(); acSel = (acSel + 1) % n; return; }
      if (e.key === 'Escape') { e.preventDefault(); acOff = true; return; }
    }
    if (e.key === 'Escape') { e.preventDefault(); close(); }
    else if (e.key === 'ArrowDown' || (e.ctrlKey && (e.key === 'n' || e.key === 'j'))) { e.preventDefault(); sel = Math.min(results.length - 1, sel + 1); scrollSel(); }
    else if (e.key === 'ArrowUp' || (e.ctrlKey && (e.key === 'p' || e.key === 'k'))) { e.preventDefault(); sel = Math.max(0, sel - 1); scrollSel(); }
    else if (isPageKey(e.key)) { e.preventDefault(); const n = pageRows(list, '.item'); sel = Math.max(0, Math.min(results.length - 1, sel + (e.key === 'PageDown' ? n : -n))); scrollSel(); }
    else if (e.key === 'Enter') { e.preventDefault(); choose(results[sel]?.e); }
    else if (e.key === 'Backspace' && query === '' && person) { person = null; }
    else if (e.key === 'Backspace' && query === '' && scope !== 'all' && ui.palette.scope === 'all') { scope = 'all'; }
  }
  async function scrollSel() {
    await tick();
    list?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
  }
  onMount(() => input?.focus());
  $effect(() => { if (scope === 'people') void ensureTeams(); });
  $effect(() => { if (scope === 'archived') void ensureArchivedTasks(); });
  void items;
</script>

<div class="overlay full" use:fitVisualViewport role="presentation" onmousedown={(e) => { if (e.target === e.currentTarget) close(); }}>
  <div class="modal" role="dialog" aria-label="Command palette">
    <div class="top">
      <span class="scope">{scopeLabel[scope]}{person ? ` · @${person}` : ''}</span>
      <input bind:this={input} bind:value={query} {oninput} {onkeydown} onkeyup={syncCaret} onclick={syncCaret} placeholder={scope === 'all' ? `Search commands, tasks, repos, PRs…   > commands  # PRs  @ people${inFileView() ? '  / files' : ''}` : person ? 'Choose an action (backspace to go back)' : scope === 'archived' ? 'Archived task to restore and open…' : scope === 'rewind' ? 'Message to rewind to before (conversation and files), newest first…' : scope === 'fork' ? 'Message to fork from before, newest first…' : scope === 'parent' ? 'Task to group this one under…' : scope === 'prs' ? 'Filter PRs  is:merged author:x  (or paste a PR link to watch it)…' : 'Type to filter…'} spellcheck="false" autocomplete="off" enterkeyhint="go" autocapitalize="off" />
      <button class="ghost close-x" onclick={close} aria-label="Close">✕</button>
    </div>
    {#if ac}
      <div class="ac" role="listbox" aria-label="Filter suggestions">
        {#each ac.items as it, i}
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <span class="aci" role="option" tabindex="-1" aria-selected={i === acSel} class:sel={i === acSel}
            onmousedown={(e) => { e.preventDefault(); acAccept(it); }} title={it.hint}>{it.label}</span>
        {/each}
        <span class="acf"><kbd>tab</kbd> complete{#if ac.items.length > 1} · <kbd>⇧tab</kbd> next{/if} · <kbd>esc</kbd></span>
      </div>
    {/if}
    <div class="list" bind:this={list} role="listbox">
      {#snippet hl(text: string, field: number, row: Row)}
        {#if row.field === field && row.indices.length > 0}{#each highlightRuns(text, row.indices) as run}{#if run.hit}<mark>{run.text}</mark>{:else}{run.text}{/if}{/each}{:else}{text}{/if}
      {/snippet}
      {#each results as row, i}
        {@const r = row.e}
        <div class="item" role="option" tabindex="-1" aria-selected={i === sel} onmousemove={() => (sel = i)} onclick={() => choose(r)} onkeydown={() => {}}>
          <span class="kind k-{r.kind}">{r.kind}</span>
          <span class="label">{@render hl(r.label, 0, row)}</span>
          {#if r.pr}
            <span class="detail">{@render hl(r.pr.ref, 1, row)} · {@render hl(r.pr.login, 2, row)}{r.pr.extra ? ` · ${r.pr.extra}` : ''}</span>
          {:else}
            <span class="detail" class:empty={!r.detail}>{@render hl(r.detail, 1, row)}</span>
          {/if}
          {#if r.keys}<kbd class="keys">{r.keys}</kbd>{/if}
        </div>
      {:else}
        <div class="none">{scope === 'prs' ? 'No PRs yet. Is a forge configured?' : scope === 'archived' && !archivedEntries.length ? 'No archived tasks.' : (scope === 'rewind' || scope === 'fork') && !pointEntries.length ? 'No messages to go back to.' : scope === 'files' && !fileEntries.length ? 'Open the Diff tab or a PR\'s Files tab first.' : 'No matches.'}</div>
      {/each}
    </div>
  </div>
</div>

<style>
  .modal { width: min(680px, 100%); }
  .top { display: flex; align-items: center; gap: var(--sp-2); padding: var(--sp-3); box-shadow: 0 1px 0 var(--border); }
  .ac { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-1); padding: var(--sp-1) var(--sp-3); box-shadow: 0 1px 0 var(--border); }
  .aci { font-family: var(--mono, monospace); font-size: var(--fs-sm); color: var(--fg-title); padding: 2px 8px; border-radius: var(--r); border: 1px solid var(--border); cursor: pointer; }
  .aci.sel { background: var(--bg-sel); border-color: var(--accent); }
  .acf { margin-left: auto; font-size: var(--fs-xs); color: var(--fg-faint); white-space: nowrap; }
  .scope { font-size: var(--fs-xs); font-weight: 600; color: var(--accent); background: var(--accent-soft); border-radius: var(--r-pill); padding: 0 var(--sp-2); line-height: 20px; white-space: nowrap; }
  input { flex: 1; border: 0; box-shadow: none !important; background: transparent; font-size: var(--fs-md); padding: var(--sp-1); }
  .list { overflow-y: auto; padding: var(--sp-1); }
  @media (max-width: 800px) {
    .modal { display: flex; }
    .list { flex: 1; min-height: 0; overscroll-behavior: contain; -webkit-overflow-scrolling: touch; }
    .top { padding: var(--sp-2) var(--sp-2) var(--sp-2) var(--sp-3); }
    input { font-size: 16px; min-height: 44px; }
    .scope { line-height: 26px; }
    .item { min-height: 48px; flex-wrap: wrap; row-gap: 0; padding: var(--sp-2) var(--sp-3); }
    .kind { width: 52px; }
    .label { flex: 1 1 0; }
    .detail { max-width: 100%; flex: 1 0 100%; padding-left: 64px; margin-top: -2px; }
    .detail.empty { display: none; }
  }
  .item { display: flex; align-items: center; gap: var(--sp-3); padding: 6px var(--sp-3); border-radius: var(--r); cursor: pointer; }
  .item { transition: background-color var(--ease); }
  .item[aria-selected='true'] { background: var(--bg-sel); box-shadow: inset 2px 0 0 var(--accent); }
  .kind { font-size: var(--fs-xs); width: 64px; color: var(--fg-faint); flex-shrink: 0; }
  .k-pr { color: var(--merged); } .k-person, .k-action { color: var(--accent); }
  .k-command { color: var(--accent); } .k-task { color: var(--ok); } .k-repo { color: var(--orange); }
  .label { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .detail { color: var(--fg-faint); font-size: var(--fs-xs); max-width: 45%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  mark { background: transparent; color: var(--accent); font-weight: 600; }
  .keys { margin-left: auto; flex-shrink: 0; }
  .none { padding: var(--sp-5); color: var(--fg-faint); text-align: center; }
</style>
