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

/** Case-insensitive unless the query has an uppercase letter (smart case). Empty / blank queries match nothing. */
export function parseQuery(q: string): { needle: string; cs: boolean } | null {
  if (q.length === 0 || q.trim().length === 0) return null;
  const cs = q !== q.toLowerCase();
  return { needle: cs ? q : q.toLowerCase(), cs };
}

/** Every occurrence in the changed / context lines of `files`, in display order (file, hunk, line). */
export function findMatches(files: DiffFile[], q: string, limit = 5000): FindMatch[] {
  const pq = parseQuery(q);
  if (!pq) return [];
  const out: FindMatch[] = [];
  for (const f of files) {
    for (const h of f.hunks) {
      for (const l of h.lines) {
        const a = anchorOf(f.path, l);
        if (!a) continue;
        const hay = pq.cs ? l.text : l.text.toLowerCase();
        let from = 0;
        for (;;) {
          const at = hay.indexOf(pq.needle, from);
          if (at < 0) break;
          out.push({ path: a.path, side: a.side, line: a.line, start: at, end: at + pq.needle.length });
          if (out.length >= limit) return out;
          from = at + pq.needle.length;
        }
      }
    }
  }
  return out;
}

/** Wrapping step through `n` matches. */
export const stepIndex = (i: number, n: number, dir: 1 | -1): number => (n <= 0 ? 0 : (((i + dir) % n) + n) % n);

/** "3 of 12" / "no matches" / "" for the find bar. */
export function findLabel(query: string, index: number, count: number): string {
  if (!parseQuery(query)) return '';
  return count === 0 ? 'no matches' : `${index + 1} of ${count}`;
}

// ---- painting (DOM) ----

type HighlightRegistry = { set(name: string, h: unknown): void; delete(name: string): void };
const registry = (): HighlightRegistry | null => (globalThis as unknown as { CSS?: { highlights?: HighlightRegistry } }).CSS?.highlights ?? null;

export function clearFindPaint() {
  const r = registry();
  r?.delete('find');
  r?.delete('find-cur');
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

/** Paint all matches under `root` and the current one distinctly. Matches whose lines are not rendered (collapsed files) are skipped. */
export function paintMatches(root: ParentNode, matches: FindMatch[], current: number) {
  const reg = registry();
  const HL = (globalThis as unknown as { Highlight?: new (...r: Range[]) => unknown }).Highlight;
  if (!reg || !HL) return;
  if (matches.length === 0) return clearFindPaint();
  const cells = new Map<string, HTMLElement[]>();
  const secs = new Map<string, HTMLElement>();
  for (const e of root.querySelectorAll<HTMLElement>('[data-file]')) secs.set(e.dataset.file ?? '', e);
  for (const path of new Set(matches.map((m) => m.path))) {
    const sec = secs.get(path);
    if (!sec) continue;
    for (const el of sec.querySelectorAll<HTMLElement>('[data-anchor]')) {
      const k = el.dataset.anchor ?? '';
      const code = el.tagName === 'TR' ? el.querySelector<HTMLElement>('td.code') : el;
      if (code) (cells.get(k) ?? cells.set(k, []).get(k)!).push(code);
    }
  }
  const all: Range[] = [];
  const cur: Range[] = [];
  matches.forEach((m, i) => {
    for (const c of cells.get(anchorKey(m)) ?? []) {
      const r = rangeIn(c, m.start, m.end);
      if (r) (i === current ? cur : all).push(r);
    }
  });
  reg.set('find', new HL(...all));
  reg.set('find-cur', new HL(...cur));
}
