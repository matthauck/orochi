// View-model helpers for rendering diffs. Pure.

import type { DiffFile, DiffHunk, DiffLine } from './types';

/**
 * M2 HOOK: every rendered diff line carries an anchor. Line selection (`v`) and comments (`c`)
 * will address lines via this value (snapshot is added by the caller from the active view).
 */
export interface LineAnchor {
  path: string;
  side: 'old' | 'new';
  line: number;
}

export function anchorOf(path: string, l: DiffLine): LineAnchor | null {
  if (l.kind === 'del' && l.old != null) return { path, side: 'old', line: l.old };
  if (l.new != null) return { path, side: 'new', line: l.new };
  return null;
}
export const anchorKey = (a: LineAnchor) => `${a.path}:${a.side}:${a.line}`;

/** A split-view row: left (old) and right (new) cells. */
export interface SplitRow {
  left: DiffLine | null;
  right: DiffLine | null;
}

/** Pairs consecutive del/add runs side by side; context lines appear on both sides. */
export function splitRows(h: DiffHunk): SplitRow[] {
  const rows: SplitRow[] = [];
  let dels: DiffLine[] = [];
  let adds: DiffLine[] = [];
  const flush = () => {
    const n = Math.max(dels.length, adds.length);
    for (let i = 0; i < n; i++) rows.push({ left: dels[i] ?? null, right: adds[i] ?? null });
    dels = [];
    adds = [];
  };
  for (const l of h.lines) {
    if (l.kind === 'del') dels.push(l);
    else if (l.kind === 'add') adds.push(l);
    else {
      flush();
      rows.push({ left: l, right: l });
    }
  }
  flush();
  return rows;
}

/** Unchanged lines hidden before hunk `i` (collapsed context separator). */
export function hiddenBefore(f: DiffFile, i: number): number {
  const h = f.hunks[i];
  if (i === 0) return Math.max(0, h.old_start - 1);
  const p = f.hunks[i - 1];
  return Math.max(0, h.old_start - (p.old_start + p.old_lines));
}

export interface TreeRow {
  kind: 'dir' | 'file';
  depth: number;
  name: string;
  file?: DiffFile;
  index?: number;
}

/** Flattened, directory-grouped tree (single-child dir chains are compressed). */
export function fileTree(files: DiffFile[]): TreeRow[] {
  type Node = { name: string; dirs: Map<string, Node>; files: Array<{ f: DiffFile; i: number }> };
  const root: Node = { name: '', dirs: new Map(), files: [] };
  files.forEach((f, i) => {
    const parts = f.path.split('/');
    let n = root;
    for (const p of parts.slice(0, -1)) {
      let c = n.dirs.get(p);
      if (!c) n.dirs.set(p, (c = { name: p, dirs: new Map(), files: [] }));
      n = c;
    }
    n.files.push({ f, i });
  });
  const rows: TreeRow[] = [];
  const walk = (n: Node, depth: number) => {
    for (const d of [...n.dirs.values()].sort((a, b) => a.name.localeCompare(b.name))) {
      let name = d.name;
      let cur = d;
      while (cur.files.length === 0 && cur.dirs.size === 1) {
        cur = [...cur.dirs.values()][0];
        name += '/' + cur.name;
      }
      rows.push({ kind: 'dir', depth, name });
      walk(cur, depth + 1);
    }
    for (const { f, i } of n.files) {
      rows.push({ kind: 'file', depth, name: f.path.split('/').pop() ?? f.path, file: f, index: i });
    }
  };
  walk(root, 0);
  return rows;
}

/** Signature used to decide whether a "viewed" mark is still valid after the file changed. */
export const fileSig = (f: DiffFile) => `${f.status}:${f.additions}:${f.deletions}:${f.hunks.length}`;

/** Diff refs for the API from the view state. */
export interface DiffView {
  mode: 'whole' | 'turn' | 'seen' | 'range';
  turn: number;
  rangeFrom: number;
  /** 0 = live */
  rangeTo: number;
}
export function refsFor(v: DiffView): { from: string; to: string } {
  switch (v.mode) {
    case 'whole':
      return { from: 'base', to: 'live' };
    case 'seen':
      return { from: 'seen', to: 'live' };
    case 'turn':
      return { from: `turn:${v.turn - 1}`, to: `turn:${v.turn}` };
    case 'range':
      return { from: `turn:${v.rangeFrom}`, to: v.rangeTo === 0 ? 'live' : `turn:${v.rangeTo}` };
  }
}
export const isLive = (v: DiffView) => v.mode === 'whole' || v.mode === 'seen' || (v.mode === 'range' && v.rangeTo === 0);

/**
 * Freeze: the live version a frozen diff holds. While `hold` (manual freeze or an open comment editor) the version
 * seen at freeze time sticks (`held ?? current`); once released it is `null` and the view follows the live version.
 */
export const heldVersion = (held: number | null, hold: boolean, current: number): number | null => (hold ? (held ?? current) : null);
/** Frozen view whose live version has moved on (the agent changed files since the freeze). */
export const isStale = (held: number | null, current: number): boolean => held !== null && held !== current;

// ---------- M2: line cursor + range selection (pure) ----------

export interface NavItem extends LineAnchor {
  text: string;
  kind: DiffLine['kind'];
}

/** Every commentable line in unified order (the order j/k walks). */
export function navItems(files: DiffFile[]): NavItem[] {
  const out: NavItem[] = [];
  for (const f of files) {
    for (const h of f.hunks) {
      for (const l of h.lines) {
        const a = anchorOf(f.path, l);
        if (a) out.push({ ...a, text: l.text, kind: l.kind });
      }
    }
  }
  return out;
}

export function parseAnchorKey(key: string): LineAnchor | null {
  const m = /^(.*):(old|new):(\d+)$/.exec(key);
  return m ? { path: m[1], side: m[2] as 'old' | 'new', line: Number(m[3]) } : null;
}

export const sameLine = (a: LineAnchor | null, b: LineAnchor | null) =>
  !!a && !!b && a.path === b.path && a.side === b.side && a.line === b.line;

/** Plain cursor step in unified order. Returns the item at the new position. */
export function stepCursor(items: NavItem[], cur: LineAnchor | null, delta: number): NavItem | null {
  if (items.length === 0) return null;
  const i = cur ? items.findIndex((x) => sameLine(x, cur)) : -1;
  if (i < 0) return delta >= 0 ? items[0] : items[items.length - 1];
  return items[Math.max(0, Math.min(items.length - 1, i + delta))];
}

/**
 * Extend a selection head by `delta` lines along the anchor's own side. A selection stays on one
 * file+side and must be contiguous (no gap between hunks), so a blocked step leaves the head in place.
 */
export function stepHead(items: NavItem[], anchor: LineAnchor, head: LineAnchor, delta: number): LineAnchor {
  const side = items.filter((x) => x.path === anchor.path && x.side === anchor.side);
  const i = side.findIndex((x) => x.line === head.line);
  const n = i + (delta >= 0 ? 1 : -1);
  if (i < 0 || n < 0 || n >= side.length) return head;
  return side[n].line === side[i].line + (delta >= 0 ? 1 : -1) ? side[n] : head;
}

/** Farthest contiguous head reachable from `anchor` toward `target` (mouse drag / shift-click). */
export function reachHead(items: NavItem[], anchor: LineAnchor, target: LineAnchor): LineAnchor {
  if (target.path !== anchor.path || target.side !== anchor.side) return anchor;
  const side = items.filter((x) => x.path === anchor.path && x.side === anchor.side);
  const ia = side.findIndex((x) => x.line === anchor.line);
  const it = side.findIndex((x) => x.line === target.line);
  if (ia < 0 || it < 0) return anchor;
  const dir = it >= ia ? 1 : -1;
  let k = ia;
  while (k !== it && side[k + dir] && side[k + dir].line === side[k].line + dir) k += dir;
  return side[k];
}

export interface LineRange {
  path: string;
  side: 'old' | 'new';
  start: number;
  end: number;
  quote: string[];
}

/** Normalised range + quoted lines for a selection (anchor/head in any order). */
export function rangeOf(items: NavItem[], anchor: LineAnchor, head: LineAnchor): LineRange | null {
  if (anchor.path !== head.path || anchor.side !== head.side) return null;
  const start = Math.min(anchor.line, head.line);
  const end = Math.max(anchor.line, head.line);
  const lines = items.filter((x) => x.path === anchor.path && x.side === anchor.side && x.line >= start && x.line <= end);
  if (lines.length !== end - start + 1) return null;
  return { path: anchor.path, side: anchor.side, start, end, quote: lines.map((x) => x.text) };
}

export const rangeKeys = (r: Pick<LineRange, 'path' | 'side' | 'start' | 'end'>): string[] =>
  Array.from({ length: r.end - r.start + 1 }, (_, i) => `${r.path}:${r.side}:${r.start + i}`);

// ---- expand context (hidden unchanged lines around hunks) ----

/** A run of unchanged lines hidden before hunk `i` (`i === hunks.length`: after the last hunk). */
export interface Gap {
  index: number;
  kind: 'head' | 'mid' | 'tail';
  /** First hidden line on the new side / old side. */
  newFrom: number;
  oldFrom: number;
  /** Hidden line count; `null` for a tail gap until the file length is known. */
  size: number | null;
}

export interface GapState {
  /** Lines revealed from the start of the gap (below the previous hunk). */
  top: number;
  /** Lines revealed from the end of the gap (above the next hunk). */
  bottom: number;
}

export const EXPAND_STEP = 20;

/** Geometry of gap `i`; `total` is the new-side line count when known (needed for the tail gap). */
export function gapAt(f: DiffFile, i: number, total: number | null = null): Gap | null {
  const n = f.hunks.length;
  if (i < 0 || i > n || n === 0) return null;
  const prev = i > 0 ? f.hunks[i - 1] : null;
  // A zero-length side reports the line *before* the change as its start.
  const newFrom = prev ? (prev.new_lines === 0 ? prev.new_start + 1 : prev.new_start + prev.new_lines) : 1;
  const oldFrom = prev ? (prev.old_lines === 0 ? prev.old_start + 1 : prev.old_start + prev.old_lines) : 1;
  const kind = i === 0 ? 'head' : i === n ? 'tail' : 'mid';
  let size: number | null;
  if (i < n) {
    const h = f.hunks[i];
    const newTo = h.new_lines === 0 ? h.new_start : h.new_start - 1;
    size = Math.max(0, newTo - newFrom + 1);
  } else {
    size = total == null ? null : Math.max(0, total - newFrom + 1);
  }
  if (size === 0) return null;
  return { index: i, kind, newFrom, oldFrom, size };
}

const ctxLine = (g: Gap, k: number, text: (newNo: number) => string | undefined): DiffLine | null => {
  const t = text(g.newFrom + k);
  return t === undefined ? null : { kind: 'ctx', old: g.oldFrom + k, new: g.newFrom + k, text: t };
};

/** Context lines revealed at the top and bottom of a gap, and how many stay hidden (`null`: unknown). */
export function gapLines(
  g: Gap,
  st: GapState,
  text: (newNo: number) => string | undefined,
): { top: DiffLine[]; bottom: DiffLine[]; remaining: number | null } {
  const top: DiffLine[] = [];
  const bottom: DiffLine[] = [];
  for (let k = 0; k < st.top; k++) {
    if (g.size != null && k >= g.size) break;
    const l = ctxLine(g, k, text);
    if (l) top.push(l);
  }
  if (g.size != null) {
    for (let k = Math.max(st.top, g.size - st.bottom); k < g.size; k++) {
      const l = ctxLine(g, k, text);
      if (l) bottom.push(l);
    }
  }
  const remaining = g.size == null ? null : Math.max(0, g.size - st.top - st.bottom);
  return { top, bottom, remaining };
}

/**
 * Next state and new-side line range to fetch for an expander click. `up` reveals lines next to the
 * following hunk, `down` next to the previous hunk, `all` the rest. Returns null when nothing is hidden.
 */
export function expandGap(
  g: Gap,
  st: GapState,
  dir: 'up' | 'down' | 'all',
  step = EXPAND_STEP,
): { state: GapState; start: number; end: number } | null {
  const remaining = g.size == null ? Infinity : g.size - st.top - st.bottom;
  if (remaining <= 0) return null;
  const all = dir === 'all';
  // The head gap only grows upward, the tail gap only downward.
  const d = g.kind === 'head' ? 'up' : g.kind === 'tail' ? 'down' : dir;
  if (all && g.size == null) {
    // Tail gap of unknown length: fetch to the end of the file (the caller clamps to its total).
    return { state: { top: st.top + 1e9, bottom: st.bottom }, start: g.newFrom + st.top, end: 2 ** 31 - 1 };
  }
  const n = all ? remaining : Math.min(step, remaining);
  if (d === 'up') {
    const end = g.newFrom + (g.size as number) - st.bottom - 1;
    return { state: { top: st.top, bottom: st.bottom + n }, start: end - n + 1, end };
  }
  const start = g.newFrom + st.top;
  return { state: { top: st.top + n, bottom: st.bottom }, start, end: start + n - 1 };
}
