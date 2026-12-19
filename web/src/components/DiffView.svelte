<script lang="ts" module>
  /** Scroll position per task + view (from|to), kept across tab switches and task changes:
   *  the file at the top of the viewport and how far into it, so it survives live updates. */
  const scrollPos = new Map<string, { path: string | null; into: number; top: number }>();
</script>

<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { api, closeFind, commentsFor, diffCacheKey, diffCache, diffCtl, diffFreeze, diffNav, diffSel, errMsg, loadDiff, setDiffTree, store, toast, toggleLayout, toggleShowResolved, ui } from '../lib/app.svelte';
  import { commentsByLine, displayEnd, lineComments, type ViewSnapshot } from '../lib/comments';
  import {
    anchorKey, cursorRows, fileSig, fileTree, groupBySince, headerAnchor, heldVersion, isHeaderAnchor, isImmutable, isLive, isStale, navItems, parseAnchorKey, parseViewed, pinnedTurn, pinRefs,
    pickCommit, pickTurn, rangeKeys, rangeOf, reachHead, refsFor, sameLine, snapToRows, stepCursor, stepFile, stepFileBy, stepHead, sumStats, turnsShown, unviewedPlan, viewedFileAt, viewedKey,
    type LineAnchor, type ViewedMark,
  } from '../lib/diffmodel';
  import type { FindMatch } from '../lib/difffind';
  import { createFindHost } from '../lib/findhost.svelte';
  import { keyHint } from '../lib/commands';
  import { relTime } from '../lib/format';
  import { reviewProgress } from '../lib/reviewprogress';
  import { statsText, turnTitle } from '../lib/turnlabel';
  import type { Comment, CommitsResponse, DiffFile, DiffResponse, TaskView } from '../lib/types';
  import RevMenu, { type RevRow } from './RevMenu.svelte';
  import BaseBranchPicker from './BaseBranchPicker.svelte';
  import CommentCard from './CommentCard.svelte';
  import CommentEditor from './CommentEditor.svelte';
  import DiffFileView from './DiffFileView.svelte';
  import DiffFind from './DiffFind.svelte';
  import FileTree from './FileTree.svelte';

  let { task }: { task: TaskView } = $props();
  // Hidden unchanged lines come from the new side of the current view.
  const expand = (path: string, start: number, end: number) =>
    api.fileLines(task.id, { path, rev: refs.to, start, end });

  // Seed from the cache so a revisit renders on the first frame (the effect below revalidates).
  const seed = ((): DiffResponse | null => {
    if (ui.diff.mode === 'unviewed') return null;
    const r = refsFor(ui.diff);
    return diffCache.peek(diffCacheKey(task.id, r.from, r.to)) ?? null;
  })();
  let data = $state<DiffResponse | null>(seed);
  let error = $state<string | null>(null);
  let loading = $state(false);
  let activePath = $state<string | null>(null);
  let scroller: HTMLElement | undefined = $state();
  let narrow = $state(false);
  /** Files folded by hand (true) or opened by hand (false); absent = follows the viewed mark. */
  let folded = $state<Record<string, boolean>>({});

  // ---- viewed marks, persisted per task (diffmodel `viewedKey`): the whole change shares one set, other views keep their own ----
  const lsRead = (k: string) => {
    try { return parseViewed(localStorage.getItem(k)); } catch { return {}; }
  };
  const vkey = $derived(viewedKey(task.id, refsFor(ui.diff).from, refsFor(ui.diff).to));
  let marks = $state<Record<string, ViewedMark>>(untrack(() => lsRead(vkey)));
  $effect.pre(() => {
    const k = vkey;
    untrack(() => (marks = lsRead(k)));
  });
  /** A file's signature in the change its mark belongs to (unviewed mode may show an incremental diff of it). */
  const sigOf = (f: DiffFile) => uv?.wholeSig.get(f.path) ?? fileSig(f);
  const isViewed = (f: DiffFile) => marks[f.path]?.sig === sigOf(f);
  const isCollapsed = (f: DiffFile) => folded[f.path] ?? isViewed(f);
  function toggleViewed(f: DiffFile, from: 'header' | 'tree' = 'tree') {
    const path = f.path;
    const marking = !isViewed(f);
    // Marking the file you are reading collapses it: continue at the next file. Anything else
    // (e.g. ticking another file in the tree) keeps what is on screen where it is.
    const advance = marking && (from === 'header' || path === activePath);
    const keep = advance ? null : anchorAt();
    if (marking) marks[path] = { sig: sigOf(f), turn: task.turn_count };
    else delete marks[path];
    delete folded[path]; // the viewed mark decides again: viewed files fold away, unviewing reopens
    try { localStorage.setItem(vkey, JSON.stringify(marks)); } catch { /* ignore */ }
    void tick().then(() => {
      if (advance) {
        const i = ordered.findIndex((x) => x.path === path);
        const next = ordered.slice(i + 1).find((x) => !isViewed(x));
        scrollToFile(next?.path ?? path, false);
      } else if (keep) restoreAnchor(keep);
    });
  }

  /** A comment was opened / clicked: unmark its file as viewed (same path as unticking the checkbox). */
  function unviewFile(path: string) {
    const f = viewedFileAt(ordered, isViewed, path);
    if (f) toggleViewed(f);
  }

  // ---- "unviewed" mode: the whole change minus files viewed and unchanged since; a file changed
  // after it was viewed shows only what changed since (turn it was viewed at -> live), with "show full" ----
  interface Uv { whole: DiffResponse; wholeSig: Map<string, string>; since: Map<string, number>; inc: Map<string, DiffFile>; hidden: Set<string> }
  let uv = $state.raw<Uv | null>(null);
  let showFull = $state<Record<string, boolean>>({});
  function compose(u: Uv): DiffResponse {
    // The hidden set is fixed when the view loads, so ticking files while reading does not make them vanish.
    const files = u.whole.files.filter((f) => !u.hidden.has(f.path)).map((f) => (!showFull[f.path] && u.inc.get(f.path)) || f);
    return { ...u.whole, files, stats: sumStats(files) };
  }
  async function loadUnviewed(id: string, to: string, fresh: boolean, signal: AbortSignal): Promise<Uv> {
    const whole = await loadDiff(id, 'base', to, fresh, signal);
    const m = untrack(() => ({ ...marks }));
    const plan = unviewedPlan(whole.files, m);
    const since = new Map<string, number>();
    const inc = new Map<string, DiffFile>();
    await Promise.all(
      [...groupBySince(plan.changed)].map(async ([t, paths]) => {
        if (t === null) return;
        try {
          const r = await api.diff(id, { from: `turn:${t}`, to, paths }, signal);
          for (const f of r.files) if (paths.includes(f.path)) { inc.set(f.path, f); since.set(f.path, t); }
        } catch { /* snapshot gone: show those files in full */ }
      }),
    );
    for (const p of plan.changed.keys()) if (!since.has(p)) since.set(p, -1);
    return { whole, wholeSig: new Map(whole.files.map((f) => [f.path, fileSig(f)])), since, inc, hidden: new Set(plan.hidden.map((f) => f.path)) };
  }
  function toggleFull(path: string) {
    showFull[path] = !showFull[path];
    if (uv) data = compose(uv);
  }

  // ---- commits mode: the task branch's commits + the uncommitted changes ----
  let commits = $state.raw<CommitsResponse | null>(null);

  // ---- fetching ----
  /** The view picked (mode, turns); `refs` is what is fetched, which a freeze pins to a turn. */
  const viewRefs = $derived(refsFor(ui.diff));
  const live = $derived(isLive(ui.diff));
  const liveVersion = $derived(live ? (store.diffVersion[task.id] ?? 0) : 0);
  // A new base branch (or the base commit it gives, e.g. after the agent rebases) changes every diff from `base`.
  const liveBaseKey = $derived(`${task.base_branch ?? ''}|${task.base_commit ?? ''}`);
  // Freeze (`f`): pins the view to the latest turn snapshot, so nothing moves until you unfreeze. A view that can't
  // be pinned to a turn (no snapshot yet, commits) holds the live diff it loaded instead.
  const pin = $derived(live && diffFreeze.pin?.task === task.id ? diffFreeze.pin : null);
  const frozenTurn = $derived(pin ? pinnedTurn(viewRefs, pin.turn) : null);
  const refs = $derived(pinRefs(viewRefs, frozenTurn));
  // A comment editor also holds the live diff, so the commented lines can't move.
  const editing = $derived(!!diffSel.editor);
  const hold = $derived(live && editing && !pin);
  let heldAt = $state<number | null>(null);
  let heldBase = $state<string | null>(null);
  $effect.pre(() => {
    heldAt = heldVersion(untrack(() => heldAt), hold, liveVersion);
    heldBase = heldVersion(untrack(() => heldBase), hold, liveBaseKey);
  });
  // The version and base the fetch effect follows: pinned while frozen or held, so a change neither refetches nor replaces `data`.
  const version = $derived(pin?.version ?? heldAt ?? liveVersion);
  const baseKey = $derived(pin?.base ?? heldBase ?? liveBaseKey);
  const stale = $derived(
    pin ? pin.version !== liveVersion || pin.base !== liveBaseKey : hold && (isStale(heldAt, liveVersion) || isStale(heldBase, liveBaseKey)),
  );
  const toggleFreeze = () => {
    if (!live) return;
    diffFreeze.pin = pin ? null : { task: task.id, turn: task.turn_count || null, version: liveVersion, base: liveBaseKey };
  };
  /** Unfreeze to everything since the turn the freeze was pinned to: what the agent did while you read. */
  const sinceFrozen = () => {
    if (frozenTurn === null) return;
    ui.diff = { ...ui.diff, mode: 'range', rangeFrom: frozenTurn, rangeTo: 0 };
    diffFreeze.pin = null;
  };
  let reqSeq = 0;
  let wholeLoaded = false;
  let lastKey = '';
  let prevVersion = -1;
  let prevBase: string | null = null;
  /** Aborts the request in flight: on Cancel, when a newer request replaces it, and on leaving the view. */
  let inflight: AbortController | null = null;
  /** The user cancelled loading this view. */
  let cancelled = $state(false);
  let retries = $state(0);
  $effect(() => () => inflight?.abort());

  /** Stop loading a diff that takes too long (e.g. a far-off base): the daemon stops its git work too. */
  function cancelLoad() {
    if (!loading || !inflight) return;
    inflight.abort();
    inflight = null;
    reqSeq++;
    lastKey = ''; // the same view can be asked for again
    loading = false;
    cancelled = true;
    // Don't leave the previous view's diff on screen as if it were this one.
    data = null;
    ui.diffFiles = [];
  }
  function retryLoad() {
    cancelled = false;
    retries++;
  }

  $effect(() => {
    const { from, to } = refs;
    const unviewed = ui.diff.mode === 'unviewed';
    version; // refetch on DiffChanged / turn_snapshotted while live
    retries;
    const id = task.id;
    const baseMoved = prevBase !== null && prevBase !== baseKey;
    prevBase = baseKey;
    // Dedupe: a re-run with the same request (e.g. ui.diff and the live version changing together) is a no-op.
    const key = `${id}|${from}|${to}|${unviewed}|${version}|${baseKey}`;
    if (key === lastKey) return;
    lastKey = key;
    const my = ++reqSeq;
    // The request this one replaces is aborted once this one has started (so one they share carries on):
    // e.g. a base picked by mistake, then the right one.
    const prev = inflight;
    const ctl = (inflight = new AbortController());
    untrack(() => (cancelled = false));
    // Stale-while-revalidate: show a cached diff at once, then refresh it. Snapshot-to-snapshot views never change.
    const hit = unviewed ? null : diffCache.peek(diffCacheKey(id, from, to));
    const immutable = isImmutable(from, to);
    const apply = (d: DiffResponse) => {
      data = d;
      error = null;
      loading = false;
      ui.diffFiles = d.files.map((f) => f.path);
    };
    untrack(() => {
      if (!unviewed) uv = null;
      if (hit) apply(hit);
      else loading = true;
    });
    if (hit && immutable) {
      prev?.abort();
      inflight = null;
      return;
    }
    // A version bump means the data changed: don't join a request that started before it.
    const changed = (prevVersion !== -1 && prevVersion !== version) || baseMoved;
    prevVersion = version;
    const load: Promise<DiffResponse> = unviewed
      ? loadUnviewed(id, to, changed, ctl.signal).then((u) => {
          if (my === reqSeq) uv = u;
          return compose(u);
        })
      : loadDiff(id, from, to, changed, ctl.signal);
    prev?.abort();
    load.then(
      (d) => {
        if (my !== reqSeq) return;
        if (inflight === ctl) inflight = null;
        apply(d);
        if (from === 'base' && to === 'live' && !unviewed) wholeLoaded = true;
      },
      (e) => {
        if (my !== reqSeq) return;
        if (inflight === ctl) inflight = null;
        lastKey = ''; // allow retry
        loading = false;
        if (hit) return; // keep showing the cached diff when only the revalidation failed
        error = errMsg(e);
        data = null;
        ui.diffFiles = [];
      },
    );
  });

  // Mark seen when leaving the whole-change view (the daemon's `seen_turn`, used for "new turns" elsewhere).
  $effect(() => {
    if (ui.diff.mode !== 'whole') return;
    const id = task.id;
    return () => {
      if (wholeLoaded) void api.markSeen(id).catch(() => {});
      wholeLoaded = false;
    };
  });

  // ---- navigation (DOM based so it works with any layout) ----
  function offsets(sel: string): Array<{ el: HTMLElement; top: number }> {
    if (!scroller) return [];
    const base = scroller.getBoundingClientRect().top;
    return [...scroller.querySelectorAll<HTMLElement>(sel)].map((el) => ({ el, top: el.getBoundingClientRect().top - base }));
  }
  // One pass per frame: the pass reads every file's rect (twice), which is wasted work on a burst of scroll events.
  let scrollRaf = 0;
  function onScroll() {
    if (scrollRaf) return;
    scrollRaf = requestAnimationFrame(() => {
      scrollRaf = 0;
      scrollPass();
    });
  }
  function scrollPass() {
    const o = offsets('[data-file]');
    let cur: string | null = o[0]?.el.dataset.file ?? null;
    for (const x of o) if (x.top <= 40) cur = x.el.dataset.file ?? cur;
    activePath = cur;
    if (restoredKey === posKey) {
      const a = anchorAt();
      if (a) scrollPos.set(posKey, a);
    }
  }
  /** Height of the sticky file header (what a revealed row must clear). */
  const stickyH = () => scroller?.querySelector<HTMLElement>('.file header')?.offsetHeight ?? 0;
  const fileEl = (path: string) =>
    [...(scroller?.querySelectorAll<HTMLElement>('[data-file]') ?? [])].find((e) => e.dataset.file === path);
  function scrollToFile(path: string, smooth = true) {
    const el = fileEl(path);
    if (el && scroller) scroller.scrollBy({ top: el.getBoundingClientRect().top - scroller.getBoundingClientRect().top - 2, behavior: smooth ? 'smooth' : 'instant' });
  }
  /** The file at the top of the viewport and how far the viewport top is into it. */
  function anchorAt(): { path: string | null; into: number; top: number } | null {
    if (!scroller?.isConnected || !scroller.clientHeight) return null; // detached / hidden: no layout
    const o = offsets('[data-file]');
    let cur = o[0];
    for (const x of o) if (x.top <= 2) cur = x;
    return { path: cur?.el.dataset.file ?? null, into: cur ? -cur.top : 0, top: scroller.scrollTop };
  }
  function restoreAnchor(a: { path: string | null; into: number; top: number }) {
    if (!scroller) return;
    const el = a.path ? fileEl(a.path) : undefined;
    if (!el) {
      scroller.scrollTop = a.top;
      return;
    }
    const top = el.getBoundingClientRect().top - scroller.getBoundingClientRect().top;
    scroller.scrollTop += top + Math.min(a.into, Math.max(0, el.offsetHeight - 20));
  }

  // Restore the saved position once per task + view, as soon as that view's diff is rendered.
  // The picked view, not the fetched refs: freezing keeps the scroll position.
  const posKey = $derived(`${task.id}|${viewRefs.from}|${viewRefs.to}|${ui.diff.mode === 'unviewed'}`);
  let restoredKey = '';
  $effect(() => {
    const key = posKey;
    if (!data || !scroller || key === restoredKey) return;
    void tick().then(() => {
      if (key !== posKey) return;
      const saved = scrollPos.get(key);
      if (saved) restoreAnchor(saved);
      else if (scroller) scroller.scrollTop = 0;
      restoredKey = key;
      onScroll();
    });
  });

  // ---- M2: line cursor, selection, comments ----
  const tree = $derived(data ? fileTree(data.files) : []);
  // Render files in tree order so scrolling / [f ]f / tree highlight all agree.
  const ordered = $derived(tree.flatMap((r) => (r.file ? [r.file] : [])));
  /** Commentable lines of the files that are open. */
  const items = $derived(navItems(ordered.filter((f) => !isCollapsed(f))));
  /** Everything j / k visits: a header row per file, plus the lines of open files. */
  const rows = $derived(cursorRows(ordered, isCollapsed));
  const turnOf = $derived(data?.to.startsWith('turn:') ? Number(data.to.slice(5)) : null);
  const view: ViewSnapshot = $derived({
    snapshot: data?.to_commit ?? 'live',
    latest: data ? data.to === 'live' || turnOf === task.turn_count : true,
  });
  // Comments on report items have no lines here (the Report tab shows them).
  const comments = $derived(lineComments(commentsFor(task.id)));
  const byLine = $derived(commentsByLine(comments, view));
  // Latest-state comments whose line is not rendered anywhere in this diff (file untouched / line out of context).
  const allKeys = $derived(new Set(navItems(data?.files ?? []).map((i) => anchorKey(i))));
  const orphans = $derived(
    view.latest && data
      ? comments.filter((c) => {
          if (c.status === 'resolved' && !ui.showResolved) return false; // resolved clutter stays out of the strip
          const e = displayEnd(c, view);
          return e === null || !allKeys.has(`${c.anchor.path}:${c.anchor.side}:${e}`);
        })
      : [],
  );
  /** Resolved itself, or a reply in a thread whose parent was resolved (agent replies stay `sent`). */
  const threadResolved = (c: Comment) =>
    c.status === 'resolved' || (c.reply_to !== null && comments.find((p) => p.id === c.reply_to)?.status === 'resolved');
  const resolvedCount = $derived(comments.filter(threadResolved).length);
  /** Anchors whose resolved comments the user opened from their one-line stub. */
  let expanded = $state<Record<string, boolean>>({});
  const range = $derived(diffSel.select ? rangeOf(items, diffSel.select.anchor, diffSel.select.head) : null);
  const hot = $derived.by(() => {
    const keys = new Set<string>();
    const ed = diffSel.editor;
    if (range) rangeKeys(range).forEach((k) => keys.add(k));
    else if (ed?.anchor && ed.mode === 'new')
      rangeKeys({ path: ed.anchor.path, side: ed.anchor.side, start: ed.anchor.start_line, end: ed.anchor.end_line }).forEach((k) => keys.add(k));
    return keys;
  });
  const cursorKey = $derived(ui.focus === 'pane' && diffSel.cursor ? anchorKey(diffSel.cursor) : null);
  const lineClass = (key: string) => (hot.has(key) ? (key === cursorKey ? 'cur sel' : 'sel') : key === cursorKey ? 'cur' : '');
  const hasExtras = (a: LineAnchor) => {
    const k = anchorKey(a);
    return byLine.has(k) || (!!diffSel.editor && diffSel.editor.mode !== 'edit' && diffSel.editor.endKey === k);
  };
  const lineLabel = (r: { path: string; side: string; start: number; end: number }) =>
    `${r.path}:${r.start === r.end ? r.start : `${r.start}-${r.end}`}${r.side === 'old' ? ' (old)' : ''}`;

  const cellFor = (key: string) =>
    [...(scroller?.querySelectorAll<HTMLElement>('[data-anchor]') ?? [])].find((e) => e.dataset.anchor === key);
  /** The element of a cursor row: a file's header, or a line's cell / row. */
  const rowEl = (a: LineAnchor): HTMLElement | undefined =>
    isHeaderAnchor(a) ? (fileEl(a.path)?.querySelector('header') as HTMLElement | null) ?? undefined : cellFor(anchorKey(a));
  /** Scroll so the cursor row is on screen with about three lines of margin; `center` recentres a far-away row (find). */
  function reveal(a: LineAnchor, center = false) {
    const el = rowEl(a);
    if (!el || !scroller) return;
    const sr = scroller.getBoundingClientRect();
    if (isHeaderAnchor(a)) {
      // The header is sticky, so measure its file's section instead.
      const top = (el.parentElement ?? el).getBoundingClientRect().top;
      if (top < sr.top + 4) scroller.scrollBy({ top: top - sr.top - 8 });
      else if (top > sr.bottom - 80) scroller.scrollBy({ top: top - sr.bottom + 140 });
      return;
    }
    const hh = stickyH();
    const r = el.getBoundingClientRect();
    const margin = 64;
    if (center) {
      if (r.top < sr.top + hh + 40 || r.bottom > sr.bottom - 40) el.scrollIntoView({ block: 'center' });
      return;
    }
    if (r.top < sr.top + hh + margin) scroller.scrollBy({ top: r.top - sr.top - hh - margin });
    else if (r.bottom > sr.bottom - margin) scroller.scrollBy({ top: r.bottom - sr.bottom + margin });
  }
  function cursorVisible(): boolean {
    const el = diffSel.cursor ? rowEl(diffSel.cursor) : undefined;
    if (!el || !scroller) return false;
    const sr = scroller.getBoundingClientRect();
    const r = el.getBoundingClientRect();
    return r.bottom > sr.top && r.top < sr.bottom;
  }
  function firstVisible(): LineAnchor | null {
    if (!scroller) return null;
    const top = scroller.getBoundingClientRect().top + 44;
    for (const el of scroller.querySelectorAll<HTMLElement>('[data-anchor]')) {
      if (el.getBoundingClientRect().top >= top) {
        const a = parseAnchorKey(el.dataset.anchor ?? '');
        if (a && items.some((x) => sameLine(x, a))) return a;
      }
    }
    return items[0] ?? null;
  }
  let hover: LineAnchor | null = null;
  /** The cursor, placed on a row if it was not (hovered line, else the first visible line). A header cursor stays. */
  function ensureCursor(): LineAnchor | null {
    const s = snapToRows(rows, diffSel.cursor);
    if (s) {
      if (!sameLine(s, diffSel.cursor)) diffSel.cursor = { path: s.path, side: s.side, line: s.line };
      return diffSel.cursor;
    }
    const c = hover && items.some((x) => sameLine(x, hover)) ? hover : firstVisible();
    diffSel.cursor = c;
    return c;
  }
  /** A real line for select / comment: a cursor on a file header means the first line of that file. */
  function ensureLine(): LineAnchor | null {
    const c = ensureCursor();
    if (c && !isHeaderAnchor(c)) return c;
    const first = c ? items.find((x) => x.path === c.path) : items[0];
    if (!first) return null;
    diffSel.cursor = { path: first.path, side: first.side, line: first.line };
    return diffSel.cursor;
  }
  function moveCursor(delta: number) {
    if (!rows.length) return;
    if (diffSel.select) {
      let head = diffSel.select.head;
      for (let i = 0; i < Math.abs(delta); i++) head = stepHead(items, diffSel.select.anchor, head, delta);
      diffSel.select.head = head;
      diffSel.cursor = head;
      reveal(head);
      return;
    }
    const cur = snapToRows(rows, diffSel.cursor);
    const n = cur ? stepCursor(rows, cur, delta) : ensureCursor();
    if (n) {
      diffSel.cursor = { path: n.path, side: n.side, line: n.line };
      reveal(diffSel.cursor);
    }
  }
  /** Half a page of rows (the cursor keeps its place relative to the screen). */
  function page(dir: 1 | -1) {
    moveCursor(dir * Math.max(3, Math.floor((scroller?.clientHeight ?? 420) / 2 / 21)));
  }
  function edge(end: boolean) {
    const r = end ? rows[rows.length - 1] : rows[0];
    if (!r || !scroller) return;
    diffSel.cursor = { path: r.path, side: r.side, line: r.line };
    ui.focus = 'pane';
    if (end) scroller.scrollTop = scroller.scrollHeight;
    else scroller.scrollTop = 0;
  }

  // ---- files: folding, jumping, stepping ----
  function toggleFolded(path: string) {
    const f = ordered.find((x) => x.path === path);
    if (!f) return;
    const collapse = !isCollapsed(f);
    folded[path] = collapse;
    if (collapse) {
      if (diffSel.select?.anchor.path === path) diffSel.select = null;
      if (diffSel.cursor?.path === path) diffSel.cursor = headerAnchor(path);
      void tick().then(() => diffSel.cursor && reveal(diffSel.cursor));
    }
  }
  /** Header click / chevron: fold the file and put the cursor on its header. */
  function onHeaderToggle(path: string) {
    diffSel.cursor = headerAnchor(path);
    ui.focus = 'pane';
    toggleFolded(path);
  }
  /** `-`: fold the file under the cursor (else the one in view). */
  function toggleCurrentFile() {
    const path = diffSel.cursor?.path ?? activePath;
    if (path) toggleFolded(path);
  }
  function jumpToFile(path: string) {
    diffSel.cursor = headerAnchor(path);
    ui.focus = 'pane';
    scrollToFile(path);
  }
  function fileStep(dir: 1 | -1) {
    const c = diffSel.cursor && cursorVisible() ? diffSel.cursor : null;
    const next = stepFile(ordered.map((f) => f.path), c?.path ?? activePath, dir, c ? isHeaderAnchor(c) : false);
    if (next) jumpToFile(next);
  }
  /** `]h` / `[h`: the cursor goes to the first line of the next / previous hunk. */
  function hunkStep(dir: 1 | -1) {
    if (!scroller) return;
    const firstOf = (h: HTMLElement) => h.querySelector<HTMLElement>('[data-anchor]');
    const hunks = [...scroller.querySelectorAll<HTMLElement>('[data-hunk]')].filter((h) => firstOf(h));
    if (!hunks.length) return;
    const hh = stickyH();
    const base = scroller.getBoundingClientRect().top;
    const curEl = diffSel.cursor && cursorVisible() ? rowEl(diffSel.cursor) : undefined;
    let target: HTMLElement | undefined;
    if (curEl) {
      const pos = (h: HTMLElement) => curEl.compareDocumentPosition(firstOf(h)!);
      target = dir === 1 ? hunks.find((h) => pos(h) & Node.DOCUMENT_POSITION_FOLLOWING) : [...hunks].reverse().find((h) => pos(h) & Node.DOCUMENT_POSITION_PRECEDING);
    } else {
      const tops = hunks.map((h) => ({ h, top: h.getBoundingClientRect().top - base }));
      target = dir === 1 ? tops.find((x) => x.top > hh + 8)?.h : ([...tops].reverse().find((x) => x.top < hh - 8) ?? tops[0]).h;
    }
    if (!target) return;
    const a = parseAnchorKey(firstOf(target)?.dataset.anchor ?? '');
    if (a) {
      diffSel.cursor = a;
      ui.focus = 'pane';
    }
    scroller.scrollBy({ top: target.getBoundingClientRect().top - base - hh - 2, behavior: 'smooth' });
  }

  // ---- file tree ----
  const treeOn = $derived(diffNav.tree ?? !narrow);
  function toggleTree() {
    setDiffTree(!treeOn);
    diffNav.treeFocus = false;
  }
  function focusTree() {
    if (!ordered.length) return;
    if (!treeOn) setDiffTree(true);
    diffNav.treeCursor = (diffSel.cursor && cursorVisible() ? diffSel.cursor.path : null) ?? activePath ?? ordered[0].path;
    diffNav.treeFocus = true;
    ui.focus = 'pane';
  }
  function treeMove(delta: number) {
    const next = stepFileBy(ordered.map((f) => f.path), diffNav.treeCursor, delta);
    if (next) diffNav.treeCursor = next;
  }
  function treeOpen() {
    const p = diffNav.treeCursor;
    diffNav.treeFocus = false;
    if (p) jumpToFile(p);
  }

  // ---- find ----
  async function revealMatch(m: FindMatch) {
    const f = ordered.find((x) => x.path === m.path);
    if (f && m.line > 0 && isCollapsed(f)) folded[m.path] = false;
    diffSel.cursor = { path: m.path, side: m.side, line: m.line };
    ui.focus = 'pane';
    await tick();
    reveal(diffSel.cursor, true);
  }
  const find = createFindHost({ files: () => ordered, root: () => scroller, reveal: revealMatch });
  // Resolved-comment stubs: a global show / hide resets what was opened or folded by hand.
  $effect(() => {
    ui.showResolved;
    untrack(() => (expanded = {}));
  });

  function toggleSelect() {
    if (diffSel.select) {
      diffSel.select = null;
      return;
    }
    const c = ensureLine();
    if (!c) return toast('No lines to select (expand the file first)');
    diffSel.select = { anchor: c, head: c };
    ui.focus = 'pane';
  }
  function openEditor() {
    const c = diffSel.select ? diffSel.select.anchor : ensureLine();
    if (!c) return toast('No lines to comment on (expand the file first)');
    const r = rangeOf(items, c, diffSel.select ? diffSel.select.head : c);
    if (!r) return toast('Select contiguous lines in one file and side');
    diffSel.editor = {
      mode: 'new',
      text: '',
      quote: r.quote,
      endKey: `${r.path}:${r.side}:${r.end}`,
      anchor: { snapshot: view.snapshot, turn: turnOf, path: r.path, start_line: r.start, end_line: r.end, side: r.side },
    };
    diffSel.select = null;
    diffSel.cursor = { path: r.path, side: r.side, line: r.end };
  }

  // mouse: click = cursor, shift-click / drag = range
  let dragFrom = $state<LineAnchor | null>(null);
  const lineAt = (e: Event): LineAnchor | null => {
    const t = e.target as HTMLElement | null;
    if (!t?.closest || t.closest('.extras')) return null;
    const el = t.closest<HTMLElement>('[data-anchor]');
    return el ? parseAnchorKey(el.dataset.anchor ?? '') : null;
  };
  function onDown(e: MouseEvent) {
    if (e.button !== 0) return;
    const a = lineAt(e);
    if (!a) return;
    ui.focus = 'pane';
    diffNav.treeFocus = false;
    if (e.shiftKey) {
      const base = diffSel.select?.anchor ?? diffSel.cursor ?? a;
      const head = reachHead(items, base, a);
      diffSel.select = { anchor: base, head };
      diffSel.cursor = head;
      e.preventDefault();
      return;
    }
    diffSel.cursor = a;
    diffSel.select = null;
    dragFrom = a;
  }
  function onOver(e: MouseEvent) {
    const a = lineAt(e);
    if (!a) return;
    if (!dragFrom) {
      hover = a;
      return;
    }
    if (sameLine(a, dragFrom) && !diffSel.select) return;
    const head = reachHead(items, dragFrom, a);
    diffSel.select = { anchor: dragFrom, head };
    diffSel.cursor = head;
    window.getSelection()?.removeAllRanges();
  }

  // jump from the tray: scroll to and focus the comment card once it is rendered
  $effect(() => {
    const id = diffSel.jumpTo;
    data; loading; byLine;
    if (!id || !data || loading) return;
    const target = untrack(() => comments.find((c) => c.id === id));
    if (target) untrack(() => unviewFile(target.anchor.path));
    if (target?.status === 'resolved' && !ui.showResolved) {
      const e = displayEnd(target, view);
      if (e !== null) expanded[`${target.anchor.path}:${target.anchor.side}:${e}`] = true;
    }
    void tick().then(() => {
      const el = [...(scroller?.querySelectorAll<HTMLElement>('[data-comment]') ?? [])].find((e) => e.dataset.comment === id);
      if (el) {
        el.scrollIntoView({ block: 'center' });
        el.focus();
        diffSel.jumpTo = null;
      } else {
        setTimeout(() => {
          if (diffSel.jumpTo === id) {
            diffSel.jumpTo = null;
            toast('That comment is not visible in this diff view');
          }
        }, 700);
      }
    });
  });

  onMount(() => {
    diffCtl.move = moveCursor;
    diffCtl.select = toggleSelect;
    diffCtl.comment = openEditor;
    diffCtl.viewOf = () => view;
    diffCtl.unviewFile = unviewFile;
    diffCtl.freeze = toggleFreeze;
    diffCtl.sinceFrozen = sinceFrozen;
    diffCtl.nextFile = () => fileStep(1);
    diffCtl.prevFile = () => fileStep(-1);
    diffCtl.nextHunk = () => hunkStep(1);
    diffCtl.prevHunk = () => hunkStep(-1);
    diffCtl.scrollToFile = scrollToFile;
    diffCtl.toggleFile = toggleCurrentFile;
    diffCtl.toggleTree = toggleTree;
    diffCtl.focusTree = focusTree;
    diffCtl.treeMove = treeMove;
    diffCtl.treeOpen = treeOpen;
    diffCtl.page = page;
    diffCtl.edge = edge;
    diffCtl.findStep = find.step;
    const mq = window.matchMedia('(max-width: 800px)');
    const upd = () => { narrow = mq.matches; };
    upd();
    mq.addEventListener('change', upd);
    return () => {
      mq.removeEventListener('change', upd);
      diffNav.treeFocus = false;
      closeFind();
      for (const k of Object.keys(diffCtl)) delete (diffCtl as Record<string, unknown>)[k];
    };
  });

  let width = $state(1000);
  const layout = $derived(narrow || width < 700 ? 'unified' : ui.layout);
  const nTurns = $derived(task.turn_count);
  const turns = $derived(store.turns[task.id] ?? []);
  const turnInfo = $derived(turns.find((t) => t.n === ui.diff.turn));
  const viewedCount = $derived(data ? data.files.filter((f) => isViewed(f)).length : 0);
  // Files left to review: the "unviewed" view leaves out the files already viewed when it loaded, so count them back in.
  const progress = $derived.by(() => {
    if (!data) return '';
    const u = ui.diff.mode === 'unviewed' ? uv : null;
    return reviewProgress(u ? u.whole.files.length : data.files.length, viewedCount + (u ? u.hidden.size : 0));
  });
  const ago = (ts: string) => {
    const r = relTime(ts, ui.now);
    return r === 'now' || !r ? r : `${r} ago`;
  };

  function setMode(m: 'whole' | 'turn' | 'unviewed' | 'commits') {
    if (m === 'turn') {
      if (ui.diff.mode === 'turn' || ui.diff.mode === 'range') return;
      // Start at the latest turn: usually the one you want to look at.
      ui.diff.mode = 'turn';
      ui.diff.turn = Math.max(1, nTurns);
    } else ui.diff.mode = m;
  }
  const step = (d: number) => {
    const from = ui.diff.mode === 'range' ? (d < 0 ? ui.diff.rangeFrom + 1 : ui.diff.rangeTo || nTurns) : ui.diff.turn;
    ui.diff.mode = 'turn';
    ui.diff.turn = Math.max(1, Math.min(nTurns, from + d));
  };

  // ---- turns picker: each turn by what it was about (the message that started it) and what it changed ----
  const shown = $derived(turnsShown(ui.diff, nTurns));
  const turnRows = $derived<RevRow[]>(
    Array.from({ length: nTurns }, (_, i) => {
      const n = i + 1;
      const t = turns.find((x) => x.n === n);
      return { key: String(n), tag: String(n), title: turnTitle(t) ?? `Turn ${n}`, stats: statsText(t?.stats), meta: t ? ago(t.created_at) : null, on: !!shown && n >= shown[0] && n <= shown[1] };
    }),
  );
  const turnLabel = $derived(
    ui.diff.mode === 'range' && shown
      ? `Turns ${shown[0]}–${shown[1]}${ui.diff.rangeTo === 0 ? ' + live' : ''}`
      : `Turn ${ui.diff.turn}${turnTitle(turnInfo) ? ` · ${turnTitle(turnInfo)}` : ''}`,
  );

  // ---- commits picker ----
  $effect(() => {
    if (ui.diff.mode !== 'commits') return;
    const id = task.id;
    liveVersion; // the branch moves as the agent commits
    api.commits(id).then(
      (c) => { if (task.id === id) commits = c; },
      (e) => toast(errMsg(e), 'error'),
    );
  });
  const commitRows = $derived.by<RevRow[]>(() => {
    if (!commits) return [];
    const sel = ui.diff.commit;
    const rows: RevRow[] = commits.commits.map((c) => ({
      key: c.sha, tag: c.short, title: c.subject, stats: statsText(c.stats), meta: `${c.author} · ${ago(c.committed_at)}`, on: !!sel && sel.shas.includes(c.sha),
    }));
    rows.push({ key: 'uncommitted', tag: '•', title: 'Uncommitted changes', stats: commits.uncommitted ? statsText(commits.uncommitted) : 'clean', meta: null, on: !sel || sel.uncommitted });
    return rows;
  });
  const commitLabel = $derived.by(() => {
    const sel = ui.diff.commit;
    if (!sel || (sel.uncommitted && sel.shas.length === 0)) return 'Uncommitted changes';
    const c = commits?.commits.find((x) => x.sha === sel.shas[0]);
    if (sel.shas.length === 1 && !sel.uncommitted) return c ? `${c.short} ${c.subject}` : sel.shas[0].slice(0, 7);
    return `${sel.shas.length} commit${sel.shas.length === 1 ? '' : 's'}${sel.uncommitted ? ' + uncommitted' : ''}`;
  });
  function onPickCommit(i: number, shift: boolean) {
    if (commits) ui.diff.commit = pickCommit(commits.commits, ui.diff.commit, i, shift);
  }
</script>

<svelte:window onmouseup={() => (dragFrom = null)} />

{#snippet sinceBadge(f: DiffFile)}
  {@const t = uv?.since.get(f.path)}
  {#if t !== undefined}
    <span class="since" title={t >= 0 ? `Viewed at turn ${t}; ${showFull[f.path] ? 'showing the whole change' : 'showing only what changed since'}` : 'Viewed earlier; changed since'}>changed since viewed</span>
    {#if t >= 0}<button class="link small" onclick={() => toggleFull(f.path)}>{showFull[f.path] ? 'only new' : 'show full'}</button>{/if}
  {/if}
{/snippet}

{#snippet extras(a: LineAnchor)}
  {@const k = anchorKey(a)}
  {@const here = byLine.get(k) ?? []}
  {@const nres = here.filter(threadResolved).length}
  {@const open = expanded[k] ?? ui.showResolved}
  {#if nres > 0 && (!open || !ui.showResolved)}
    <button class="rstub" onclick={() => (expanded[k] = !open)} aria-expanded={open} title="Resolved comments on this line">{open ? '▾' : '✓'} resolved · {nres}</button>
  {/if}
  {#each here as c (c.id)}{#if !threadResolved(c) || open}<CommentCard {c} {view} onToggle={threadResolved(c) ? () => (expanded[k] = false) : undefined} />{/if}{/each}
  {#if diffSel.editor && diffSel.editor.mode !== 'edit' && diffSel.editor.endKey === k && diffSel.editor.anchor}
    {#key diffSel.editor}<CommentEditor label={lineLabel({ path: diffSel.editor.anchor.path, side: diffSel.editor.anchor.side, start: diffSel.editor.anchor.start_line, end: diffSel.editor.anchor.end_line })} />{/key}
  {/if}
{/snippet}

<div class="wrap">
  <div class="bar">
    <div class="seg" role="group" aria-label="Diff view">
      <button class:on={ui.diff.mode === 'whole'} onclick={() => setMode('whole')} title={task.done_at ? 'base → final snapshot' : 'base → live working tree'}>Whole change</button>
      <button class:on={ui.diff.mode === 'unviewed'} onclick={() => setMode('unviewed')} title="Files you have not marked viewed, and what changed in a viewed file since you marked it">Unviewed</button>
      <button class:on={ui.diff.mode === 'turn' || ui.diff.mode === 'range'} disabled={nTurns === 0} onclick={() => setMode('turn')} title="What each turn changed: [t / ]t">Turns</button>
      <button class:on={ui.diff.mode === 'commits'} onclick={() => setMode('commits')} title="The branch's commits, and what is not committed yet">Commits</button>
    </div>

    {#if (ui.diff.mode === 'turn' || ui.diff.mode === 'range') && nTurns > 0}
      <div class="stepper">
        <button class="ghost" onclick={() => step(-1)} disabled={(shown?.[0] ?? 1) <= 1} aria-label="Previous turn">‹</button>
        <RevMenu label={turnLabel} rows={turnRows} onPick={(i, shift) => (ui.diff = pickTurn(ui.diff, i + 1, shift))} hint="Click a turn · shift-click to select a range" />
        <button class="ghost" onclick={() => step(1)} disabled={(shown?.[1] ?? nTurns) >= nTurns} aria-label="Next turn">›</button>
        {#if ui.diff.mode === 'turn' && turnInfo?.stats}<span class="dim">{statsText(turnInfo.stats)}</span>{/if}
      </div>
    {:else if ui.diff.mode === 'commits'}
      <div class="stepper">
        <RevMenu label={commitLabel} rows={commitRows} onPick={onPickCommit} hint="Click a commit · shift-click to select a range" empty="Loading commits…" />
      </div>
    {:else if ui.diff.mode === 'unviewed' && uv}
      <span class="dim uvnote">{uv.hidden.size ? `${uv.hidden.size} viewed file${uv.hidden.size === 1 ? '' : 's'} hidden` : 'Nothing marked viewed yet'}{uv.since.size ? ` · ${uv.since.size} changed since viewed` : ''}</span>
    {/if}

    {#if data?.base_branch && (ui.diff.mode === 'whole' || ui.diff.mode === 'unviewed')}
      <BaseBranchPicker {task} current={data.base_branch} source={data.base_source} />
    {/if}
    <span class="spacer"></span>
    {#if diffSel.cursor || diffSel.select}
      <span class="selbar">
        <button class:on={!!diffSel.select} onclick={toggleSelect} title="Select lines (v), then j/k to extend">Select <kbd>v</kbd></button>
        <button class="primary" onclick={openEditor} title="Comment on the selection or cursor line (c)">Comment{range ? ` ${range.start === range.end ? 'L' + range.start : `L${range.start}-${range.end}`}` : ''} <kbd>c</kbd></button>
      </span>
    {/if}
    {#if resolvedCount > 0}
      <button class="ghost" class:on={ui.showResolved} aria-pressed={ui.showResolved} onclick={toggleShowResolved} title="Resolved comments are one-line stubs by default">{ui.showResolved ? 'Hide' : 'Show'} resolved ({resolvedCount})</button>
    {/if}
    {#if loading && data}
      <span class="loading late" role="status"><i class="spin"></i>Loading <button class="sm ghost" onclick={cancelLoad} title="Stop computing this diff">Cancel</button></span>
    {/if}
    {#if stale}
      <span class="stale" role="status">Agent changed files{frozenTurn !== null ? ` since turn ${frozenTurn}` : ''} ·
        {#if editing}<span class="dim">refresh after commenting</span>{:else}{#if frozenTurn !== null}<button class="link" onclick={sinceFrozen} title="Unfreeze and show what changed since turn {frozenTurn} ({keyHint('diff.sinceFrozen')})">Show changes since turn {frozenTurn}</button> · {/if}<button class="link" onclick={toggleFreeze}>{pin ? 'Unfreeze' : 'Refresh'}</button>{/if}</span>
    {/if}
    {#if live && !task.done_at}
      <button class="ghost" class:on={!!pin || editing} aria-pressed={!!pin || editing} disabled={editing} onclick={toggleFreeze}
        title={editing ? 'Frozen while a comment is open' : frozenTurn !== null ? `Showing the snapshot of turn ${frozenTurn}: unfreeze for the live working tree (f)` : pin ? 'Unfreeze live updates (f)' : 'Freeze at the latest turn (f)'}
        >{frozenTurn !== null ? `Frozen at turn ${frozenTurn}` : pin || editing ? 'Frozen' : 'Freeze'} <kbd>f</kbd></button>
    {/if}
    {#if live && !task.done_at && !pin}<span class="livebadge" title="Updates on DiffChanged events"><i></i>live</span>{/if}
    {#if data}<span class="stats dim">{progress} <span class="a">+{data.stats.additions}</span> <span class="d">−{data.stats.deletions}</span></span>{/if}
    <button class="ghost" class:on={treeOn} onclick={toggleTree} title="Toggle file tree">Files <kbd class="hide-sm">{keyHint('diff.tree')}</kbd></button>
    <button class="ghost hide-sm" onclick={toggleLayout} title="Side-by-side / unified">{ui.layout === 'split' ? 'Split' : 'Unified'}</button>
  </div>

  {#if diffNav.find.open}<DiffFind onStep={find.step} />{/if}

  <div class="main">
    {#if treeOn && data && data.files.length > 0}
      <FileTree rows={tree} active={activePath} cursor={diffNav.treeCursor} focused={diffNav.treeFocus} {isViewed} onToggleViewed={(f) => toggleViewed(f)} onPick={(p) => { diffNav.treeFocus = false; if (narrow) setDiffTree(false); jumpToFile(p); }} />
    {/if}

    <!-- svelte-ignore a11y_no_static_element_interactions, a11y_mouse_events_have_key_events -->
    <div class="scroll" data-scroll bind:this={scroller} bind:clientWidth={width} onscroll={onScroll} onmousedown={onDown} onmouseover={onOver} class:dragging={!!dragFrom && !!diffSel.select}>
      {#if error}
        <div class="msg err">{error}</div>
      {:else if cancelled && !data}
        <div class="msg">Stopped loading this diff.<div class="msgact"><button class="sm" onclick={retryLoad}>Load it</button></div></div>
      {:else if !data}
        <div class="msg"><i class="spin"></i>Loading diff…{#if loading}<div class="msgact late"><button class="sm ghost" onclick={cancelLoad} title="Stop computing this diff">Cancel</button></div>{/if}</div>
      {:else if data.files.length === 0 && data.no_worktree}
        <div class="msg">No worktree yet. The agent is reading at the clone root and takes a worktree (EnterWorktree) when it starts changing files.</div>
      {:else if data.files.length === 0 && ui.diff.mode === 'unviewed' && uv?.hidden.size}
        <div class="msg">Nothing unviewed: every changed file is marked viewed and unchanged since.</div>
      {:else if data.files.length === 0}
        <div class="msg">No changes in this view.</div>
      {:else}
        {#if orphans.length > 0}
          <div class="orph">
            <div class="oh">{orphans.length} comment{orphans.length === 1 ? '' : 's'} not shown in this diff (lines unchanged or gone)</div>
            {#each orphans as c (c.id)}<CommentCard {c} {view} showQuote />{/each}
          </div>
        {/if}
        {#each ordered as f (f.path)}
          <DiffFileView file={f} {layout} viewed={isViewed(f)} onToggleViewed={() => toggleViewed(f, 'header')} collapsed={isCollapsed(f)} onToggleCollapsed={() => onHeaderToggle(f.path)} lineExtras={extras} {hasExtras} {lineClass} {expand} badge={uv?.since.size ? sinceBadge : undefined} />
        {/each}
      {/if}
    </div>
  </div>
</div>

<style>
  .wrap { display: flex; flex-direction: column; flex: 1; min-height: 0; }
  .bar { display: flex; align-items: center; gap: 10px; padding: 6px 12px; box-shadow: 0 1px 0 var(--border); background: var(--bg-elev); flex-wrap: wrap; }
  .seg { display: inline-flex; background: var(--ctl); border-radius: var(--r); overflow: hidden; padding: 2px; gap: 2px; }
  .seg button { border: 0; border-radius: var(--r-sm); background: transparent; padding: 3px 10px; color: var(--fg-dim); }
  .seg button.on { background: var(--bg-elev); color: var(--fg-title); box-shadow: var(--shadow-sm); }
  .stepper { display: flex; align-items: center; gap: 6px; font-size: var(--fs-sm); }
  .uvnote { font-size: var(--fs-sm); }
  .since { font-size: var(--fs-xs); color: var(--warn); border: 1px solid currentColor; border-radius: 999px; padding: 0 6px; white-space: nowrap; }
  .link.small { border: 0; background: transparent; padding: 0; color: var(--accent); text-decoration: underline; cursor: pointer; font-size: var(--fs-xs); white-space: nowrap; }
  .spacer { flex: 1; }
  .dim { color: var(--fg-faint); }
  .stats { font-size: var(--fs-xs); } .a { color: var(--ok); } .d { color: var(--err); }
  .stale { font-size: var(--fs-xs); color: var(--warn, var(--fg-dim)); border: 0; background: var(--ctl); border-radius: 999px; padding: 1px 8px; }
  .stale .link { border: 0; background: transparent; padding: 0; color: var(--accent); text-decoration: underline; cursor: pointer; font: inherit; }
  .livebadge { display: inline-flex; align-items: center; gap: 4px; font-size: var(--fs-xs); color: var(--ok); }
  .livebadge i { width: 6px; height: 6px; border-radius: 50%; background: var(--ok); animation: p 1.6s ease-in-out infinite; }
  @keyframes p { 50% { opacity: 0.25; } }
  .main { flex: 1; display: flex; min-height: 0; position: relative; }
  .bar > button.on { background: var(--accent-soft); color: var(--accent); }
  .rstub { display: block; margin: 1px 8px 2px 56px; padding: 0 6px; border: 0; background: transparent; color: var(--fg-faint); font: var(--fs-xs) var(--sans); cursor: pointer; text-align: left; }
  .rstub:hover { color: var(--ok); }
  .selbar { display: inline-flex; gap: 6px; }
  .selbar button.on { background: var(--accent); color: var(--accent-fg); }
  .orph { border: 1px solid var(--err); border-radius: 8px; margin-bottom: 12px; padding-bottom: 4px; background: var(--bg-elev); }
  .oh { padding: 4px 10px; color: var(--err); font-size: var(--fs-sm); font-weight: 600; }
  .scroll.dragging { user-select: none; }
  /* No top padding here: sticky file headers must sit flush with the scrollport's top edge. The top gap lives in ::before and scrolls away. */
  .scroll { flex: 1; min-width: 0; overflow: auto; padding: 0 12px 12px; }
  .scroll::before { content: ''; display: block; height: 12px; }
  .msg { color: var(--fg-dim); padding: 30px; text-align: center; }
  /* Fast loads finish before Cancel shows, so it doesn't flash. */
  .late { animation: late 0s 600ms both; }
  @keyframes late { from { visibility: hidden; } }
  .msg.err { color: var(--err); }
  .loading { display: inline-flex; align-items: center; gap: 6px; font-size: var(--fs-xs); color: var(--fg-dim); }
  .loading button { font-size: var(--fs-xs); padding: 1px 8px; }
  .msgact { margin-top: 10px; }
  .spin { display: inline-block; width: 10px; height: 10px; margin-right: 6px; vertical-align: -1px; border: 1.5px solid var(--border-strong); border-top-color: var(--accent); border-radius: 50%; animation: spin 0.8s linear infinite; }
  .loading .spin { margin-right: 0; }
  @keyframes spin { to { transform: rotate(360deg); } }
  @media (max-width: 800px) {
    .hide-sm { display: none; }
    .bar { padding: 2px var(--sp-3); gap: var(--sp-1) var(--sp-2); }
    .seg { max-width: 100%; overflow-x: auto; scrollbar-width: none; }
    .seg::-webkit-scrollbar { display: none; }
    .seg button { flex: none; white-space: nowrap; }
    .scroll { padding: 0 6px 6px; -webkit-overflow-scrolling: touch; overscroll-behavior: contain; }
    .scroll::before { height: 6px; }
    .seg button { padding: 3px 6px; font-size: var(--fs-sm); }
  }
  /* Touch targets: 44px on phones and touch-only devices. */
  @media (max-width: 800px), (hover: none) and (pointer: coarse) {
    .bar button, .seg button { min-height: 44px; }
    .bar { row-gap: 0; }
  }
</style>
