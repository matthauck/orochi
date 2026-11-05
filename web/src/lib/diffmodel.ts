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
