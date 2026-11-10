<script lang="ts" module>
  /** Scroll position per task + view (from|to), kept across tab switches and task changes:
   *  the file at the top of the viewport and how far into it, so it survives live updates. */
  const scrollPos = new Map<string, { path: string | null; into: number; top: number }>();
</script>

<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { api, commentsFor, diffCacheKey, diffCache, diffCtl, diffSel, errMsg, loadDiff, store, toast, toggleLayout, toggleShowResolved, ui } from '../lib/app.svelte';
  import { commentsByLine, displayEnd, type ViewSnapshot } from '../lib/comments';
  import {
    anchorKey, fileSig, fileTree, groupBySince, heldVersion, isImmutable, isLive, isStale, navItems, parseAnchorKey, parseViewed, pickCommit, pickTurn,
    rangeKeys, rangeOf, reachHead, refsFor, sameLine, stepCursor, stepHead, sumStats, turnsShown, unviewedPlan, viewedKey, type LineAnchor, type ViewedMark,
  } from '../lib/diffmodel';
  import { relTime } from '../lib/format';
  import { statsText, turnTitle } from '../lib/turnlabel';
  import type { Comment, CommitsResponse, DiffFile, DiffResponse, TaskView } from '../lib/types';
  import RevMenu, { type RevRow } from './RevMenu.svelte';
  import CommentCard from './CommentCard.svelte';
  import CommentEditor from './CommentEditor.svelte';
  import DiffFileView from './DiffFileView.svelte';

  let { task }: { task: TaskView } = $props();
  // Hidden unchanged lines come from the new side of the current view.
  const expand = (path: string, start: number, end: number) =>
    api.fileLines(task.id, { path, rev: refsFor(ui.diff).to, start, end });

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
  let showTree = $state(true);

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
  function toggleViewed(f: DiffFile, from: 'header' | 'tree' = 'tree') {
    const path = f.path;
    const marking = !isViewed(f);
    // Marking the file you are reading collapses it: continue at the next file. Anything else
    // (e.g. ticking another file in the tree) keeps what is on screen where it is.
    const advance = marking && (from === 'header' || path === activePath);
    const keep = advance ? null : anchorAt();
    if (marking) marks[path] = { sig: sigOf(f), turn: task.turn_count };
    else delete marks[path];
    try { localStorage.setItem(vkey, JSON.stringify(marks)); } catch { /* ignore */ }
    void tick().then(() => {
      if (advance) {
        const i = ordered.findIndex((x) => x.path === path);
        const next = ordered.slice(i + 1).find((x) => !isViewed(x));
        scrollToFile(next?.path ?? path, false);
      } else if (keep) restoreAnchor(keep);
    });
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
  async function loadUnviewed(id: string, fresh: boolean): Promise<Uv> {
    const whole = await loadDiff(id, 'base', 'live', fresh);
    const m = untrack(() => ({ ...marks }));
    const plan = unviewedPlan(whole.files, m);
    const since = new Map<string, number>();
    const inc = new Map<string, DiffFile>();
    await Promise.all(
      [...groupBySince(plan.changed)].map(async ([t, paths]) => {
        if (t === null) return;
        try {
          const r = await api.diff(id, { from: `turn:${t}`, to: 'live', paths });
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
  const refs = $derived(refsFor(ui.diff));
  const live = $derived(isLive(ui.diff));
  const liveVersion = $derived(live ? (store.diffVersion[task.id] ?? 0) : 0);
  // Freeze: manual toggle, plus automatically while a comment editor is open so the commented lines can't move.
  let frozen = $state(false);
  const editing = $derived(!!diffSel.editor);
  const hold = $derived(live && (frozen || editing));
  let heldAt = $state<number | null>(null);
  $effect.pre(() => {
    heldAt = heldVersion(untrack(() => heldAt), hold, liveVersion);
  });
  // The version the fetch effect follows: pinned while held, so version bumps neither refetch nor replace `data`.
  const version = $derived(heldAt ?? liveVersion);
  const stale = $derived(hold && isStale(heldAt, liveVersion));
  $effect(() => {
    task.id;
    untrack(() => (frozen = false));
  });
  const toggleFreeze = () => {
    if (live) frozen = !frozen;
  };
  let reqSeq = 0;
  let wholeLoaded = false;
  let lastKey = '';
  let prevVersion = -1;

  $effect(() => {
    const { from, to } = refs;
    const unviewed = ui.diff.mode === 'unviewed';
    version; // refetch on DiffChanged / turn_snapshotted while live
    const id = task.id;
    // Dedupe: a re-run with the same request (e.g. ui.diff and the live version changing together) is a no-op.
    const key = `${id}|${from}|${to}|${unviewed}|${version}`;
    if (key === lastKey) return;
    lastKey = key;
    const my = ++reqSeq;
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
    if (hit && immutable) return;
    // A version bump means the data changed: don't join a request that started before it.
    const changed = prevVersion !== -1 && prevVersion !== version;
    prevVersion = version;
    const load: Promise<DiffResponse> = unviewed
      ? loadUnviewed(id, changed).then((u) => {
          if (my === reqSeq) uv = u;
          return compose(u);
        })
      : loadDiff(id, from, to, changed);
    load.then(
      (d) => {
        if (my !== reqSeq) return;
        apply(d);
        if (from === 'base' && to === 'live' && !unviewed) wholeLoaded = true;
      },
      (e) => {
        if (my !== reqSeq) return;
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
  function go(sel: string, dir: 1 | -1) {
    const o = offsets(sel);
    if (!o.length || !scroller) return;
    // Non-file targets (hunks) must land just below the sticky file header, not under it.
    const off = sel === '[data-file]' ? 0 : (scroller.querySelector<HTMLElement>('.file header')?.offsetHeight ?? 0);
    let t: { top: number } | undefined;
    if (dir === 1) t = o.find((x) => x.top > off + 8);
    else t = [...o].reverse().find((x) => x.top < off - 8) ?? o[0];
    if (t) scroller.scrollBy({ top: t.top - off - 2, behavior: 'smooth' });
  }
  function onScroll() {
    const o = offsets('[data-file]');
    let cur: string | null = o[0]?.el.dataset.file ?? null;
    for (const x of o) if (x.top <= 40) cur = x.el.dataset.file ?? cur;
    activePath = cur;
    if (restoredKey === posKey) {
      const a = anchorAt();
      if (a) scrollPos.set(posKey, a);
    }
  }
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
  const posKey = $derived(`${task.id}|${refs.from}|${refs.to}|${ui.diff.mode === 'unviewed'}`);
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
  const visibleFiles = $derived((data ? fileTree(data.files).flatMap((r) => (r.file ? [r.file] : [])) : []).filter((f) => !isViewed(f)));
  const items = $derived(navItems(visibleFiles));
  const turnOf = $derived(data?.to.startsWith('turn:') ? Number(data.to.slice(5)) : null);
  const view: ViewSnapshot = $derived({
    snapshot: data?.to_commit ?? 'live',
    latest: data ? data.to === 'live' || turnOf === task.turn_count : true,
  });
  const comments = $derived(commentsFor(task.id));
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
  function reveal(a: LineAnchor) {
    const el = cellFor(anchorKey(a));
    if (!el || !scroller) return;
    const sr = scroller.getBoundingClientRect();
    const r = el.getBoundingClientRect();
    const hh = scroller.querySelector<HTMLElement>('.file header')?.offsetHeight ?? 0;
    if (r.top < sr.top + hh + 44) scroller.scrollBy({ top: r.top - sr.top - hh - 60 });
    else if (r.bottom > sr.bottom - 24) scroller.scrollBy({ top: r.bottom - sr.bottom + 60 });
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
  function ensureCursor(): LineAnchor | null {
    if (diffSel.cursor && items.some((x) => sameLine(x, diffSel.cursor))) return diffSel.cursor;
    const c = hover && items.some((x) => sameLine(x, hover)) ? hover : firstVisible();
    diffSel.cursor = c;
    return c;
  }
  function moveCursor(delta: number) {
    if (!items.length) return;
    if (diffSel.select) {
      const head = stepHead(items, diffSel.select.anchor, diffSel.select.head, delta);
      diffSel.select.head = head;
      diffSel.cursor = head;
      reveal(head);
      return;
    }
    const placed = diffSel.cursor && items.some((x) => sameLine(x, diffSel.cursor));
    const n = placed ? stepCursor(items, diffSel.cursor, delta) : ensureCursor();
    if (n) {
      diffSel.cursor = { path: n.path, side: n.side, line: n.line };
      reveal(diffSel.cursor);
    }
  }
  function toggleSelect() {
    if (diffSel.select) {
      diffSel.select = null;
      return;
    }
    const c = ensureCursor();
    if (!c) return toast('No lines to select');
    diffSel.select = { anchor: c, head: c };
    ui.focus = 'pane';
  }
  function openEditor() {
    const c = diffSel.select ? diffSel.select.anchor : ensureCursor();
    if (!c) return toast('No lines to comment on');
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
    diffCtl.freeze = toggleFreeze;
    diffCtl.nextFile = () => go('[data-file]', 1);
    diffCtl.prevFile = () => go('[data-file]', -1);
    diffCtl.nextHunk = () => go('[data-hunk]', 1);
    diffCtl.prevHunk = () => go('[data-hunk]', -1);
    diffCtl.scrollToFile = scrollToFile;
    const mq = window.matchMedia('(max-width: 800px)');
    const upd = () => { narrow = mq.matches; showTree = !mq.matches; };
    upd();
    mq.addEventListener('change', upd);
    return () => {
      mq.removeEventListener('change', upd);
      for (const k of Object.keys(diffCtl)) delete (diffCtl as Record<string, unknown>)[k];
    };
  });

  let width = $state(1000);
  const layout = $derived(narrow || width < 700 ? 'unified' : ui.layout);
  const tree = $derived(data ? fileTree(data.files) : []);
  // Render files in tree order so scrolling / [f ]f / tree highlight all agree.
  const ordered = $derived(tree.flatMap((r) => (r.file ? [r.file] : [])));
  const nTurns = $derived(task.turn_count);
  const turns = $derived(store.turns[task.id] ?? []);
  const turnInfo = $derived(turns.find((t) => t.n === ui.diff.turn));
  const viewedCount = $derived(data ? data.files.filter((f) => isViewed(f)).length : 0);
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
  {@const open = ui.showResolved || !!expanded[k]}
  {#if nres > 0 && !ui.showResolved}
    <button class="rstub" onclick={() => (expanded[k] = !expanded[k])} aria-expanded={open} title="Resolved comments on this line">{open ? '▾' : '✓'} resolved · {nres}</button>
  {/if}
  {#each here as c (c.id)}{#if !threadResolved(c) || open}<CommentCard {c} {view} />{/if}{/each}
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
    {#if stale}
      <span class="stale" role="status">Agent changed files ·
        {#if editing}<span class="dim">refresh after commenting</span>{:else}<button class="link" onclick={() => (frozen = false)}>Refresh</button>{/if}</span>
    {/if}
    {#if live && !task.done_at}
      <button class="ghost" class:on={frozen || editing} aria-pressed={frozen || editing} disabled={editing} onclick={toggleFreeze} title={editing ? 'Frozen while a comment is open' : 'Freeze / unfreeze live updates (f)'}>{frozen || editing ? 'Frozen' : 'Freeze'} <kbd>f</kbd></button>
    {/if}
    {#if live && !task.done_at}<span class="livebadge" title="Updates on DiffChanged events"><i></i>live</span>{/if}
    {#if data}<span class="stats dim">{data.stats.files} files <span class="a">+{data.stats.additions}</span> <span class="d">−{data.stats.deletions}</span> · {viewedCount} viewed</span>{/if}
    <button class="ghost hide-sm" onclick={() => (showTree = !showTree)} title="Toggle file tree">Files</button>
    <button class="ghost hide-sm" onclick={toggleLayout} title="Side-by-side / unified">{ui.layout === 'split' ? 'Split' : 'Unified'}</button>
  </div>

  <div class="main">
    {#if showTree && data && data.files.length > 0}
      <nav class="tree" aria-label="Changed files">
        {#each tree as r}
          {#if r.kind === 'dir'}
            <div class="dir mono" style="padding-left:{8 + r.depth * 12}px">{r.name}/</div>
          {:else if r.file}
            {@const f = r.file}
            <div class="tf" class:active={activePath === f.path} style="padding-left:{8 + r.depth * 12}px">
              <input type="checkbox" checked={isViewed(f)} onchange={() => toggleViewed(f)} aria-label="Viewed {f.path}" />
              <button class="ghost name mono" class:done={isViewed(f)} onclick={() => scrollToFile(f.path)} title={f.path}>{r.name}</button>
              <span class="st st-{f.status}">{f.status[0].toUpperCase()}</span>
            </div>
          {/if}
        {/each}
      </nav>
    {/if}

    <!-- svelte-ignore a11y_no_static_element_interactions, a11y_mouse_events_have_key_events -->
    <div class="scroll" data-scroll bind:this={scroller} bind:clientWidth={width} onscroll={onScroll} onmousedown={onDown} onmouseover={onOver} class:dragging={!!dragFrom && !!diffSel.select}>
      {#if error}
        <div class="msg err">{error}</div>
      {:else if !data}
        <div class="msg">Loading diff…</div>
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
          <DiffFileView file={f} {layout} viewed={isViewed(f)} onToggleViewed={() => toggleViewed(f, 'header')} lineExtras={extras} {hasExtras} {lineClass} {expand} badge={uv?.since.size ? sinceBadge : undefined} />
        {/each}
      {/if}
    </div>
  </div>
</div>

<style>
  .wrap { display: flex; flex-direction: column; flex: 1; min-height: 0; }
  .bar { display: flex; align-items: center; gap: 10px; padding: 6px 12px; border-bottom: 1px solid var(--border); background: var(--bg-elev); flex-wrap: wrap; }
  .seg { display: inline-flex; border: 1px solid var(--border-strong); border-radius: 6px; overflow: hidden; }
  .seg button { border: 0; border-radius: 0; background: transparent; padding: 3px 10px; color: var(--fg-dim); }
  .seg button + button { border-left: 1px solid var(--border-strong); }
  .seg button.on { background: var(--accent); color: var(--accent-fg); }
  .stepper { display: flex; align-items: center; gap: 6px; font-size: var(--fs-sm); }
  .uvnote { font-size: var(--fs-sm); }
  .since { font-size: var(--fs-xs); color: var(--warn); border: 1px solid currentColor; border-radius: 999px; padding: 0 6px; white-space: nowrap; }
  .link.small { border: 0; background: transparent; padding: 0; color: var(--accent); text-decoration: underline; cursor: pointer; font-size: var(--fs-xs); white-space: nowrap; }
  .spacer { flex: 1; }
  .dim { color: var(--fg-faint); }
  .stats { font-size: var(--fs-xs); } .a { color: var(--ok); } .d { color: var(--err); }
  .stale { font-size: var(--fs-xs); color: var(--warn, var(--fg-dim)); border: 1px solid var(--border-strong); border-radius: 999px; padding: 1px 8px; }
  .stale .link { border: 0; background: transparent; padding: 0; color: var(--accent); text-decoration: underline; cursor: pointer; font: inherit; }
  .livebadge { display: inline-flex; align-items: center; gap: 4px; font-size: var(--fs-xs); color: var(--ok); }
  .livebadge i { width: 6px; height: 6px; border-radius: 50%; background: var(--ok); animation: p 1.6s ease-in-out infinite; }
  @keyframes p { 50% { opacity: 0.25; } }
  .main { flex: 1; display: flex; min-height: 0; }
  .tree { width: 230px; flex-shrink: 0; overflow-y: auto; border-right: 1px solid var(--border); background: var(--bg); padding: 6px 0; }
  .dir { color: var(--fg-faint); font-size: var(--fs-xs); padding: 4px 8px 2px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .tf { display: flex; align-items: center; gap: 5px; padding-right: 8px; }
  .tf.active { background: var(--bg-sel); }
  .tf input { margin: 0; }
  .name { flex: 1; min-width: 0; text-align: left; padding: 1px 3px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; border: 0; }
  .name.done { color: var(--fg-faint); text-decoration: line-through; }
  .st { font: 700 var(--fs-xs) var(--mono); color: var(--fg-faint); }
  .st-added { color: var(--ok); } .st-deleted { color: var(--err); } .st-modified { color: var(--accent); }
  .bar > button.on { background: var(--bg-sel); }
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
  .msg.err { color: var(--err); }
  @media (max-width: 800px) {
    .tree { position: absolute; z-index: 5; right: 0; width: 70%; height: 60%; box-shadow: var(--shadow); }
    .hide-sm { display: none; }
    .scroll { padding: 0 6px 6px; }
    .scroll::before { height: 6px; }
    .seg button { padding: 3px 6px; font-size: var(--fs-sm); }
  }
</style>
