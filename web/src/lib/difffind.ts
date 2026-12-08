// In-app find for diffs (the browser's own find cannot see collapsed files, lazily painted hunks, or
// syntax-highlighted spans in every webview). Matching is pure; painting uses the CSS Custom Highlight API.

import { anchorKey, anchorOf } from './diffmodel';
import type { DiffFile } from './types';

export interface FindMatch {
  path: string;
  side: 'old' | 'new';
  line: number;
  /** Character offsets in the line's text, [start, end). */
  start: number;
  end: number;
}

export interface FindOpts {
  regex?: boolean;
  /** Stop after this many matches (default 5000). */
  limit?: number;
  /** Wall-clock budget for one search pass in ms (default 200); exceeded -> partial results, `truncated`. */
  budgetMs?: number;
}
export interface FindResult {
  matches: FindMatch[];
  /** Hit the match cap: the real count is higher ("5000+"). */
  capped: boolean;
  /** Ran out of time budget: results are partial. */
  truncated: boolean;
  /** Invalid regex. */
  error: boolean;
}
export const FIND_LIMIT = 5000;

const EMPTY: FindResult = { matches: [], capped: false, truncated: false, error: false };

/** Case-insensitive unless the query has an uppercase letter (smart case). Empty / blank queries match nothing. */
export function parseQuery(q: string): { needle: string; cs: boolean } | null {
  if (q.length === 0 || q.trim().length === 0) return null;
  const cs = q !== q.toLowerCase();
  return { needle: cs ? q : q.toLowerCase(), cs };
}

/** Smart case for regexes: escapes like \S or \W do not count as uppercase. */
export const regexIsCaseSensitive = (q: string): boolean => {
  const bare = q.replace(/\\./g, '');
  return bare !== bare.toLowerCase();
};

/**
 * Heuristic ReDoS guard (a single `exec` cannot be interrupted): reject a quantified group that contains its own
 * quantifier (`(a+)+`) or alternatives that start with the same character (`(a|ab)*`).
 */
export function isBacktrackProne(q: string): boolean {
  const bare = q.replace(/\\./g, 'x').replace(/\[[^\]]*\]/g, 'x');
  for (const m of bare.matchAll(/\(([^()]*)\)([*+]|\{\d*,\d*\})/g)) {
    const body = m[1].replace(/^\?[:=!]|^\?<[=!]/, '');
    if (/[*+]|\{\d*,\d*\}/.test(body)) return true;
    if (body.includes('|')) {
      const firsts = body.split('|').map((a) => a[0] ?? '');
      if (new Set(firsts).size < firsts.length) return true;
    }
  }
  return false;
}

/** Compile a regex query (global, `i` unless smart case says otherwise); null when invalid, blank or backtrack-prone. */
export function compileRegex(q: string): RegExp | null {
  if (q.trim().length === 0 || isBacktrackProne(q)) return null;
  try {
    return new RegExp(q, regexIsCaseSensitive(q) ? 'g' : 'gi');
  } catch {
    return null;
  }
}

/** Longest line a regex is run on: bounds the damage of a backtracking pattern on minified code. */
const REGEX_LINE_MAX = 2000;

/** A compiled query: `scan` reports every occurrence in one text (`lower` = text.toLowerCase(), used when case-insensitive). */
export interface Finder {
  /** Calls `push(start, end)` per non-empty occurrence; stops and returns false as soon as `push` returns false. */
  scan(text: string, lower: string, push: (start: number, end: number) => boolean): boolean;
}

/**
 * Compile a query once (smart case; `regex` selects the regex mode with its backtracking guard). 'empty' = blank
 * query (matches nothing), 'error' = invalid or backtrack-prone regex. Shared by the diff and DOM finds.
 */
export function compileFinder(q: string, regex: boolean): Finder | 'empty' | 'error' {
  if (regex) {
    if (q.trim().length === 0) return 'empty';
    const re = compileRegex(q);
    if (!re) return 'error';
    return {
      scan(text, _lower, push) {
        const t = text.length > REGEX_LINE_MAX ? text.slice(0, REGEX_LINE_MAX) : text;
        re.lastIndex = 0;
        for (let m = re.exec(t); m; m = re.exec(t)) {
          if (m[0].length === 0) {
            re.lastIndex++;
            if (re.lastIndex > t.length) break;
            continue;
          }
          if (!push(m.index, m.index + m[0].length)) return false;
        }
        return true;
      },
    };
  }
  const pq = parseQuery(q);
  if (!pq) return 'empty';
  return {
    scan(text, lower, push) {
      const hay = pq.cs ? text : lower;
      for (let from = 0; ; ) {
        const at = hay.indexOf(pq.needle, from);
        if (at < 0) break;
        if (!push(at, at + pq.needle.length)) return false;
        from = at + pq.needle.length;
      }
      return true;
    },
  };
}

/** One file's searchable text, built once per DiffFile object (not per keystroke). */
interface FileIndex {
  path: string;
  /** The header text as displayed: "old → new" or "path". */
  title: string;
  titleLower: string;
  lines: { side: 'old' | 'new'; line: number; text: string; lower: string }[];
}
const indexCache = new WeakMap<DiffFile, FileIndex>();
function indexOf(f: DiffFile): FileIndex {
  let ix = indexCache.get(f);
  if (ix) return ix;
  const title = f.old_path ? `${f.old_path} → ${f.path}` : f.path;
  ix = { path: f.path, title, titleLower: title.toLowerCase(), lines: [] };
  for (const h of f.hunks) {
    for (const l of h.lines) {
      const a = anchorOf(f.path, l);
      if (!a) continue;
      ix.lines.push({ side: a.side, line: a.line, text: l.text, lower: l.text.toLowerCase() });
    }
  }
  indexCache.set(f, ix);
  return ix;
}

/**
 * Every occurrence in the file paths and in the changed / context lines of `files`, in display order
 * (file: path first, then hunk lines). Path matches have `line: 0` (the header row). Capped and time-budgeted.
 */
export function searchFiles(files: DiffFile[], q: string, o: FindOpts = {}): FindResult {
  const limit = o.limit ?? FIND_LIMIT;
  const budget = o.budgetMs ?? 200;
  const finder = compileFinder(q, !!o.regex);
  if (finder === 'empty') return EMPTY;
  if (finder === 'error') return { ...EMPTY, error: true };
  const out: FindMatch[] = [];
  const t0 = performance.now();
  let capped = false;
  let truncated = false;

  // Push every occurrence in one text; returns false when the cap is reached.
  const scan = (path: string, side: 'old' | 'new', line: number, text: string, lower: string): boolean =>
    finder.scan(text, lower, (start, end) => {
      out.push({ path, side, line, start, end });
      return out.length < limit;
    });

  outer: for (const f of files) {
    const ix = indexOf(f);
    if (!scan(ix.path, 'new', 0, ix.title, ix.titleLower)) {
      capped = true;
      break;
    }
    let n = 0;
    for (const l of ix.lines) {
      if (!scan(ix.path, l.side, l.line, l.text, l.lower)) {
        capped = true;
        break outer;
      }
      if ((++n & 255) === 0 && performance.now() - t0 > budget) {
        truncated = true;
        break outer;
      }
    }
    if (performance.now() - t0 > budget) {
      truncated = true;
      break;
    }
  }
  return { matches: out, capped, truncated, error: false };
}

/** Matches only; kept for callers that do not need the flags. */
export function findMatches(files: DiffFile[], q: string, limit = FIND_LIMIT, o: Omit<FindOpts, 'limit'> = {}): FindMatch[] {
  return searchFiles(files, q, { ...o, limit }).matches;
}

export const groupByFile = (ms: FindMatch[]): Map<string, FindMatch[]> => {
  const g = new Map<string, FindMatch[]>();
  for (const m of ms) (g.get(m.path) ?? g.set(m.path, []).get(m.path)!).push(m);
  return g;
};

/** Wrapping step through `n` matches. */
export const stepIndex = (i: number, n: number, dir: 1 | -1): number => (n <= 0 ? 0 : (((i + dir) % n) + n) % n);

/** "3 of 12" / "5000+" / "no matches" / "invalid regex" / "" for the find bar. */
export function findLabel(query: string, index: number, count: number, o: { capped?: boolean; truncated?: boolean; error?: boolean } = {}): string {
  if (query.trim().length === 0) return '';
  if (o.error) return 'invalid regex';
  if (count === 0) return 'no matches';
  return `${index + 1} of ${count}${o.capped || o.truncated ? '+' : ''}`;
}

// ---- painting (DOM) ----

type HighlightRegistry = { set(name: string, h: unknown): void; delete(name: string): void };
const registry = (): HighlightRegistry | null => (globalThis as unknown as { CSS?: { highlights?: HighlightRegistry } }).CSS?.highlights ?? null;

type HighlightLike = { clear(): void; add(r: Range): void };

// One Highlight object per name, refilled in place. WebKit (the macOS / iOS apps' WKWebView) does not repaint the old
// ranges when a highlight is replaced in or deleted from the registry, so matches stayed painted after the find bar
// closed. `clear()` on the Highlight itself repaints them.
const painted = new Map<string, HighlightLike>();

function fill(reg: HighlightRegistry, name: string, ranges: Range[]) {
  let h = painted.get(name);
  if (!h) {
    const HL = (globalThis as unknown as { Highlight?: new (...r: Range[]) => HighlightLike }).Highlight;
    if (!HL) return;
    h = new HL();
    painted.set(name, h);
  }
  h.clear();
  for (const r of ranges) h.add(r);
  reg.set(name, h);
}

/** Replace the painted highlights: every match, and the current one distinctly. */
export function setFindPaint(all: Range[], cur: Range[]) {
  const reg = registry();
  if (!reg) return;
  fill(reg, 'find', all);
  fill(reg, 'find-cur', cur);
}

export function clearFindPaint() {
  const reg = registry();
  for (const [name, h] of painted) {
    h.clear();
    reg?.delete(name);
  }
}

/** Range over characters [start, end) of a code cell's text, skipping the +/- sign column. */
function rangeIn(cell: HTMLElement, start: number, end: number): Range | null {
  const w = document.createTreeWalker(cell, NodeFilter.SHOW_TEXT);
  let pos = 0;
  let sNode: Text | null = null;
  let sOff = 0;
  const range = document.createRange();
  for (let n = w.nextNode() as Text | null; n; n = w.nextNode() as Text | null) {
    if (n.parentElement?.closest('.sg')) continue;
    const len = n.data.length;
    if (!sNode && start < pos + len) {
      sNode = n;
      sOff = start - pos;
    }
    if (sNode && end <= pos + len) {
      range.setStart(sNode, sOff);
      range.setEnd(n, end - pos);
      return range;
    }
    pos += len;
  }
  return null;
}

const MAX_RANGES = 3000;

/**
 * Paint matches for the files rendered near the viewport (one screen above and below) and the current
 * match distinctly. Pure DOM reads plus two registry writes: it never mutates the page, so a
 * MutationObserver watching `root` cannot be re-triggered by it.
 */
export function paintMatches(root: ParentNode, byFile: Map<string, FindMatch[]>, current: FindMatch | undefined) {
  const reg = registry();
  const HL = (globalThis as unknown as { Highlight?: new (...r: Range[]) => unknown }).Highlight;
  if (!reg || !HL) return;
  if (byFile.size === 0) return clearFindPaint();
  const vh = globalThis.innerHeight || 800;
  const near = (r: DOMRect) => r.bottom >= -vh && r.top <= 2 * vh;
  const all: Range[] = [];
  const cur: Range[] = [];
  for (const sec of root.querySelectorAll<HTMLElement>('[data-file]')) {
    const ms = byFile.get(sec.dataset.file ?? '');
    if (!ms) continue;
    // The current match is always painted (it may sit just outside the window while the scroll settles).
    const isCurFile = !!current && current.path === sec.dataset.file;
    if (!isCurFile && !near(sec.getBoundingClientRect())) continue;
    let cells: Map<string, HTMLElement[]> | null = null;
    for (const m of ms) {
      if (all.length >= MAX_RANGES) break;
      const isCur = m === current;
      if (m.line === 0) {
        const el = sec.querySelector<HTMLElement>('header .path');
        const r = el && rangeIn(el, m.start, m.end);
        if (r) (isCur ? cur : all).push(r);
        continue;
      }
      if (!cells) {
        cells = new Map();
        for (const el of sec.querySelectorAll<HTMLElement>('[data-anchor]')) {
          const code = el.tagName === 'TR' ? el.querySelector<HTMLElement>('td.code') : el;
          if (code) (cells.get(el.dataset.anchor ?? '') ?? cells.set(el.dataset.anchor ?? '', []).get(el.dataset.anchor ?? '')!).push(code);
        }
      }
      for (const c of cells.get(anchorKey(m)) ?? []) {
        if (!isCur && !near(c.getBoundingClientRect())) continue;
        const r = rangeIn(c, m.start, m.end);
        if (r) (isCur ? cur : all).push(r);
      }
    }
  }
  setFindPaint(all, cur);
}
