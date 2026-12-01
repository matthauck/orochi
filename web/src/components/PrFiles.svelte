<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { closeFind, diffNav, errMsg, loadPrFiles, prFilesCache, prFilesCtl, prFilesKey, setDiffTree, toggleLayout, toggleShowResolved, ui } from '../lib/app.svelte';
  import { fileSig, fileTree, stepFile, stepFileBy, viewedFileAt, type LineAnchor } from '../lib/diffmodel';
  import type { FindMatch } from '../lib/difffind';
  import { createFindHost } from '../lib/findhost.svelte';
  import { keyHint } from '../lib/commands';
  import { relTime, renderMarkdown } from '../lib/format';
  import { prKey } from '../lib/reduce';
  import type { DiffFile, PrDiffResponse, PrRef, PrThread } from '../lib/types';
  import DiffFileView from './DiffFileView.svelte';
  import DiffFind from './DiffFind.svelte';
  import FileTree from './FileTree.svelte';

  let { ref, threads, headSha }: { ref: PrRef; threads: PrThread[]; headSha: string } = $props();

  const cached = untrack(() => prFilesCache.peek(prFilesKey(ref, headSha))) ?? null;
  let data = $state<PrDiffResponse | null>(cached);
  let error = $state<string | null>(null);
  let loading = $state(!cached);
  let q = $state('');
  let seq = 0;
  /** Aborts the request in flight: on Cancel, when a newer one replaces it, and on leaving the view. */
  let inflight: AbortController | null = null;
  /** The user cancelled loading the files. */
  let cancelled = $state(false);
  let retries = $state(0);
  $effect(() => () => inflight?.abort());

  const key = $derived(prKey(ref));

  /** Stop waiting on a slow forge; the daemon drops its request too. */
  function cancelLoad() {
    if (!loading || !inflight) return;
    inflight.abort();
    inflight = null;
    seq++;
    loading = false;
    cancelled = true;
    data = null; // not the previous head's files as if they were this one's
  }

  // Fetch when the PR or its head commit changes.
  $effect(() => {
    key;
    retries;
    const sha = headSha;
    const my = ++seq;
    const prev = inflight;
    inflight = null;
    untrack(() => (cancelled = false));
    // Keyed by head sha, so a cached list is exact for that commit: show it at once and skip the request.
    const hit = prFilesCache.peek(prFilesKey(ref, sha));
    if (hit) {
      prev?.abort();
      data = hit; error = null; loading = false;
      return;
    }
    loading = true;
    const ctl = (inflight = new AbortController());
    const done = () => { if (inflight === ctl) inflight = null; };
    loadPrFiles(ref, sha, ctl.signal).then(
      (d) => { if (my === seq) { done(); data = d; error = null; loading = false; } },
      (e) => { if (my === seq) { done(); error = errMsg(e); loading = false; } },
    );
    prev?.abort(); // after starting this one, so a request they share carries on
  });

  // ---- viewed state, persisted per PR; a file's change signature invalidates it ----
  const vkey = () => `orochi.prviewed.${key}`;
  const load = (): Record<string, string> => { try { return JSON.parse(localStorage.getItem(vkey()) ?? '{}'); } catch { return {}; } };
  let viewed = $state<Record<string, string>>(load());
  $effect(() => { key; viewed = load(); });
  function save() { try { localStorage.setItem(vkey(), JSON.stringify(viewed)); } catch { /* ignore */ } }
  const isViewed = (f: DiffFile) => viewed[f.path] === fileSig(f);
  /** Files folded by hand (true) or opened by hand (false); absent = follows the viewed mark. */
  let folded = $state<Record<string, boolean>>({});
  /** A review thread was clicked: unmark its file as viewed so it stays open. */
  function unviewFile(path: string) {
    const f = viewedFileAt(data?.files ?? [], isViewed, path);
    if (f) toggle(f);
  }
  const isCollapsed = (f: DiffFile) => folded[f.path] ?? isViewed(f);
  function toggle(f: DiffFile) {
    if (isViewed(f)) delete viewed[f.path]; else viewed[f.path] = fileSig(f);
    delete folded[f.path]; // the viewed mark decides again
    save();
  }
  function markAll(on: boolean) {
    for (const f of shown) { if (on) viewed[f.path] = fileSig(f); else delete viewed[f.path]; delete folded[f.path]; }
    save();
  }

  const shown = $derived((data?.files ?? []).filter((f) => !q.trim() || f.path.toLowerCase().includes(q.trim().toLowerCase())));
  const tree = $derived(fileTree(shown));
  /** Files in tree order, so the tree, `[f ]f` and the page all agree. */
  const ordered = $derived(tree.flatMap((r) => (r.file ? [r.file] : [])));
  const viewedCount = $derived((data?.files ?? []).filter(isViewed).length);

  // ---- review threads shown under the lines they are about ----
  const byLine = $derived.by(() => {
    const m = new Map<string, PrThread[]>();
    for (const t of threads) {
      if (t.line == null) continue;
      const k = `${t.path}:new:${t.line}`;
      m.set(k, [...(m.get(k) ?? []), t]);
    }
    return m;
  });
  const anchorThreads = (a: LineAnchor) => byLine.get(`${a.path}:${a.side}:${a.line}`) ?? [];
  const hasExtras = (a: LineAnchor) => anchorThreads(a).length > 0;
  /** Resolved threads the user opened from their one-line stub. */
  let openThreadIds = $state<Record<string, boolean>>({});
  const resolvedCount = $derived(threads.filter((t) => t.is_resolved && t.line != null).length);
  const sinceTs = $derived(ui.prSeenBefore[key] ?? null);
  const isNew = (at: string) => !!sinceTs && at > sinceTs;

  let root: HTMLElement | undefined = $state();
  const scrollBox = () => root?.closest<HTMLElement>('[data-scroll]') ?? null;
  const secOf = (path: string) => [...(root?.querySelectorAll<HTMLElement>('[data-file]') ?? [])].find((e) => e.dataset.file === path);

  // ---- the file in view (tree highlight) ----
  let activePath = $state<string | null>(null);
  function onScroll() {
    const box = scrollBox();
    if (!box || !root) return;
    const line = box.getBoundingClientRect().top + 48;
    let cur: string | null = null;
    for (const el of root.querySelectorAll<HTMLElement>('[data-file]')) {
      if (el.getBoundingClientRect().top <= line) cur = el.dataset.file ?? cur;
      else break;
    }
    activePath = cur ?? ordered[0]?.path ?? null;
  }
  $effect(() => {
    ordered; // files appearing / filtering moves what is in view
    void tick().then(onScroll);
  });

  // ---- file navigation, folding, tree (the same commands as the task Diff tab; no line cursor here, so j / k scroll) ----
  function jump(path: string, smooth = true) {
    secOf(path)?.scrollIntoView({ block: 'start', behavior: smooth ? 'smooth' : 'instant' });
  }
  function fileStep(dir: 1 | -1) {
    const next = stepFile(ordered.map((f) => f.path), activePath, dir, false);
    if (next) jump(next);
  }
  function toggleFolded(path: string) {
    const f = ordered.find((x) => x.path === path);
    if (!f) return;
    const collapse = !isCollapsed(f);
    folded[path] = collapse;
    if (collapse) void tick().then(() => jump(path, false));
  }
  // Phones: unified only, and the file list is a drawer that starts closed (as in the task diff view).
  let narrow = $state(typeof window !== 'undefined' && !!window.matchMedia?.('(max-width: 800px)').matches);
  $effect(() => {
    const mq = window.matchMedia('(max-width: 800px)');
    const upd = () => { narrow = mq.matches; };
    upd();
    mq.addEventListener('change', upd);
    return () => mq.removeEventListener('change', upd);
  });
  const treeOn = $derived(diffNav.tree ?? !narrow);
  function focusTree() {
    if (!ordered.length) return;
    if (!treeOn) setDiffTree(true);
    diffNav.treeCursor = activePath ?? ordered[0].path;
    diffNav.treeFocus = true;
    ui.focus = 'pane';
  }
  function treeOpen() {
    const p = diffNav.treeCursor;
    diffNav.treeFocus = false;
    if (p) jump(p);
  }

  // ---- find ----
  async function revealMatch(m: FindMatch) {
    if (m.line > 0 && (folded[m.path] ?? isViewed(ordered.find((f) => f.path === m.path) ?? ({} as DiffFile)))) folded[m.path] = false;
    await tick();
    if (m.line === 0) return void (secOf(m.path)?.scrollIntoView({ block: 'start' }));
    const key = `${m.path}:${m.side}:${m.line}`;
    const cell = [...(secOf(m.path)?.querySelectorAll<HTMLElement>('[data-anchor]') ?? [])].find((e) => e.dataset.anchor === key);
    cell?.scrollIntoView({ block: 'center' });
  }
  // Publish the file list for the palette's "Find file in diff" (the task Diff tab does the same).
  $effect(() => {
    ui.diffFiles = ordered.map((f) => f.path);
    return () => { ui.diffFiles = []; };
  });
  const find = createFindHost({ files: () => ordered, root: () => root, reveal: revealMatch });

  onMount(() => {
    const box = scrollBox();
    let raf = 0;
    const onS = () => { cancelAnimationFrame(raf); raf = requestAnimationFrame(onScroll); };
    box?.addEventListener('scroll', onS, { passive: true });
    Object.assign(prFilesCtl, {
      nextFile: () => fileStep(1),
      prevFile: () => fileStep(-1),
      scrollToFile: jump,
      toggleFile: () => { if (activePath) toggleFolded(activePath); },
      toggleTree: () => { setDiffTree(!treeOn); diffNav.treeFocus = false; },
      focusTree,
      treeMove: (d: number) => { const n = stepFileBy(ordered.map((f) => f.path), diffNav.treeCursor, d); if (n) diffNav.treeCursor = n; },
      treeOpen,
      page: (dir: 1 | -1) => scrollBox()?.scrollBy({ top: dir * (scrollBox()?.clientHeight ?? 400) * 0.5, behavior: 'smooth' }),
      findStep: find.step,
    });
    return () => {
      box?.removeEventListener('scroll', onS);
      cancelAnimationFrame(raf);
      for (const k of Object.keys(prFilesCtl)) delete (prFilesCtl as Record<string, unknown>)[k];
      diffNav.treeFocus = false;
      closeFind();
    };
  });
  // A global show / hide resets threads opened or folded by hand.
  $effect(() => {
    ui.showResolved;
    untrack(() => (openThreadIds = {}));
  });
  const threadsIn = (path: string) => threads.filter((t) => t.path === path && !t.is_resolved).length;
</script>

{#snippet extras(a: LineAnchor)}
  {#each anchorThreads(a) as t (t.id)}
    {#if t.is_resolved && !(openThreadIds[t.id] ?? ui.showResolved)}
      <button class="rstub" onclick={() => (openThreadIds[t.id] = true)} title="Resolved review thread; click to expand">✓ resolved · @{t.comments[0]?.author ?? '?'}</button>
    {:else}
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="thr" class:resolved={t.is_resolved} onclick={() => unviewFile(t.path)}>
      <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
      <div class="thh" class:fold={t.is_resolved} onclick={t.is_resolved ? () => (openThreadIds[t.id] = false) : undefined} title={t.is_resolved ? 'Click to collapse' : undefined}><span class="dim">review thread{t.is_resolved ? ' · resolved' : ''}{t.is_outdated ? ' · outdated' : ''}</span></div>
      {#each t.comments as c (c.id)}
        <div class="cm"><strong>@{c.author}</strong> <span class="dim">{relTime(c.created_at, ui.now)} ago</span>{#if isNew(c.created_at)}<span class="new">new</span>{/if}
          <div class="md">{@html renderMarkdown(c.body)}</div></div>
      {/each}
    </div>
    {/if}
  {/each}
{/snippet}

<div class="files" data-pr-files bind:this={root} style:--diff-sticky-top={diffNav.find.open ? 'calc(var(--pr-sticky, 0px) + 40px)' : undefined}>
  {#if cancelled && !data}
    <div class="state">Stopped loading the changed files. <button class="link" onclick={() => { cancelled = false; retries++; }}>Load them</button></div>
  {:else if loading && !data}
    <div class="state">Loading changed files…<span class="late"> <button class="link" onclick={cancelLoad} title="Stop waiting for the forge">Cancel</button></span></div>
  {:else if error}
    <div class="state err">Could not load the diff: {error}</div>
  {:else if data}
    <div class="bar">
      <strong>{data.stats.files} file{data.stats.files === 1 ? '' : 's'}</strong>
      <span class="a mono">+{data.stats.additions}</span> <span class="d mono">−{data.stats.deletions}</span>
      <span class="dim">{viewedCount}/{data.files.length} viewed</span>
      {#if loading}<span class="dim late">Loading new head… <button class="link" onclick={cancelLoad} title="Stop waiting for the forge">Cancel</button></span>{/if}
      <input class="q" type="text" placeholder="Filter files" bind:value={q} />
      <button class="ghost hide-sm" onclick={() => markAll(true)} title="Mark the listed files viewed">Mark viewed</button>
      <button class="ghost hide-sm" onclick={() => markAll(false)}>Unmark</button>
      {#if resolvedCount > 0}
        <button class="ghost" class:on={ui.showResolved} aria-pressed={ui.showResolved} onclick={toggleShowResolved} title="Resolved review threads are one-line stubs by default">{ui.showResolved ? 'Hide' : 'Show'} resolved ({resolvedCount})</button>
      {/if}
      <button class="ghost" class:on={treeOn} onclick={() => setDiffTree(!treeOn)} title="Toggle file tree">Files <kbd class="hide-sm">{keyHint('diff.tree')}</kbd></button>
      <button class="ghost hide-sm" onclick={toggleLayout} title="Toggle side-by-side / unified">{ui.layout === 'split' ? 'Unified' : 'Side by side'}</button>
    </div>
    {#if data.truncated}
      <div class="warn">Showing the first {data.files.length} of {data.stats.files} files. Open the PR on the forge for the rest.</div>
    {/if}
    {#if diffNav.find.open}<DiffFind onStep={find.step} />{/if}
    <div class="layout">
      {#if treeOn && ordered.length > 1}
        {#if narrow}<button class="scrim" aria-label="Close file list" onclick={() => setDiffTree(false)}></button>{/if}
        <aside class="side">
          <FileTree rows={tree} active={activePath} cursor={diffNav.treeCursor} focused={diffNav.treeFocus} isViewed={isViewed} onToggleViewed={toggle} onPick={(p) => { diffNav.treeFocus = false; if (narrow) setDiffTree(false); jump(p); }} note={(f) => (threadsIn(f.path) ? `${threadsIn(f.path)} 💬` : '')} />
        </aside>
      {/if}
      <div class="list">
        {#each ordered as f (f.path)}
          <DiffFileView file={f} layout={narrow ? 'unified' : ui.layout} viewed={isViewed(f)} onToggleViewed={() => toggle(f)} collapsed={isCollapsed(f)} onToggleCollapsed={() => toggleFolded(f.path)} lineExtras={extras} {hasExtras} />
        {:else}
          <div class="state">{data.files.length ? 'No file matches the filter.' : 'The forge reports no changed files.'}</div>
        {/each}
      </div>
    </div>
  {/if}
</div>

<style>
  .files { padding-top: 6px; }
  .state { padding: 22px 4px; color: var(--fg-dim); }
  .state.err { color: var(--err); }
  .link { border: 0; background: transparent; padding: 0; color: var(--accent); text-decoration: underline; cursor: pointer; font: inherit; }
  /* Fast loads finish before Cancel shows, so it doesn't flash. */
  .late { animation: late 0s 600ms both; }
  @keyframes late { from { visibility: hidden; } }
  .bar { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; margin-bottom: 8px; font-size: var(--fs-sm); }
  .q { flex: 1; min-width: 120px; max-width: 260px; }
  .warn { background: var(--warn-soft); border: 0; color: var(--warn); border-radius: var(--r); padding: 5px 10px; margin-bottom: 8px; font-size: var(--fs-sm); }
  .a { color: var(--ok); } .d { color: var(--err); }
  .dim { color: var(--fg-faint); font-size: var(--fs-sm); }
  .thr { margin: 4px 8px 6px 56px; border: 0; border-left: 3px solid var(--accent); border-radius: var(--r); background: var(--bg-elev); padding: 6px 10px; font: var(--fs-sm)/1.45 var(--sans, inherit); white-space: normal; }
  .bar button.on { background: var(--accent-soft); color: var(--accent); }
  .rstub { display: block; margin: 1px 8px 2px 56px; padding: 0 6px; border: 0; background: transparent; color: var(--fg-faint); font: var(--fs-xs) var(--sans, inherit); cursor: pointer; text-align: left; }
  .rstub:hover { color: var(--ok); }
  .thr.resolved { opacity: 0.6; border-left-color: var(--fg-faint); }
  .thh { margin-bottom: 2px; }
  .thh.fold { cursor: pointer; }
  .layout { display: flex; align-items: flex-start; gap: 12px; }
  .list { flex: 1; min-width: 0; }
  .side { position: sticky; top: calc(var(--diff-sticky-top, 0px) + 4px); display: flex; flex-direction: column; max-height: calc(100vh - 220px); flex-shrink: 0; border: 1px solid var(--border); border-radius: var(--r-lg); overflow: hidden; background: var(--bg-panel); }
  .side :global(.tree) { border-right: 0; min-height: 0; }
  .scrim { display: none; }
  @media (max-width: 800px) {
    .hide-sm { display: none; }
    .files { padding-top: 0; }
    .bar { gap: var(--sp-1) var(--sp-2); }
    .bar .q { flex: 1 1 100%; max-width: none; order: 10; min-height: 44px; }
    .bar button { min-height: 44px; }
    .layout { display: block; }
    .scrim { display: block; position: fixed; inset: 0; z-index: 40; background: var(--scrim); border: 0; border-radius: 0; min-height: 0; }
    .side { position: fixed; z-index: 41; left: 0; top: 0; bottom: 0; width: min(86vw, 360px); max-height: none; border-radius: 0; border-width: 0 1px 0 0; box-shadow: var(--shadow); padding-top: env(safe-area-inset-top); background: var(--bg-elev); }
    .side :global(.wrap) { position: static; width: 100%; box-shadow: none; }
    .thr { margin: 4px 0 6px 12px; }
    .rstub { margin-left: 12px; min-height: 44px; }
    .thr .md :global(table) { display: block; overflow-x: auto; }
  }
  .cm + .cm { border-top: 1px solid var(--border); margin-top: 6px; padding-top: 6px; }
  .new { margin-left: 6px; font-size: var(--fs-xs); color: var(--accent); border: 0; background: var(--accent-soft); border-radius: 8px; padding: 0 5px; }
  .md :global(p) { margin: 3px 0; }
  .md :global(pre) { background: var(--bg-sunk); padding: 6px 8px; border-radius: 5px; overflow-x: auto; }
</style>
