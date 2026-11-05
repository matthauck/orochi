// Pure helpers for M2 line comments: message composition, re-anchoring, display placement.
// `composeMessage`, `reanchor` and `evaluateComment` are the reference implementations for docs/api-m2.md.

import type { Comment, CommentAnchor } from './types';

// ---------- ordering + message composition ----------

/** Message order: path (byte order), start_line, created_at, id. */
export function sortForSend<T extends Pick<Comment, 'anchor' | 'created_at' | 'id'>>(cs: T[]): T[] {
  return [...cs].sort(
    (a, b) =>
      cmp(a.anchor.path, b.anchor.path) ||
      a.anchor.start_line - b.anchor.start_line ||
      cmp(a.created_at, b.created_at) ||
      cmp(a.id, b.id),
  );
}
const cmp = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);

export function rangeLabel(a: Pick<CommentAnchor, 'start_line' | 'end_line'>): string {
  return a.start_line === a.end_line ? `${a.start_line}` : `${a.start_line}-${a.end_line}`;
}

/** Backtick run longer than any inside `lines` (min 3). */
export function fenceFor(lines: string[]): string {
  let longest = 0;
  for (const l of lines) for (const m of l.matchAll(/`+/g)) longest = Math.max(longest, m[0].length);
  return '`'.repeat(Math.max(3, longest + 1));
}

/** Compose the single steering message. Format is specified in docs/api-m2.md ("Message format"). */
export function composeMessage(
  comments: Array<Pick<Comment, 'anchor' | 'quote' | 'body' | 'created_at' | 'id'>>,
  note?: string,
): string {
  const sorted = sortForSend(comments);
  const parts = [`Review comments on your changes (${sorted.length}):`];
  sorted.forEach((c, i) => {
    const a = c.anchor;
    let s = `## ${i + 1}. ${a.path}:${rangeLabel(a)}${a.side === 'old' ? ' (old)' : ''}`;
    if (c.quote.length > 0) {
      const f = fenceFor(c.quote);
      s += `\n${f}\n${c.quote.join('\n')}\n${f}`;
    }
    s += `\n${c.body.trim()}`;
    parts.push(s);
  });
  const n = (note ?? '').trim();
  if (n) parts.push(`## Overall\n${n}`);
  return parts.join('\n\n');
}

// ---------- re-anchoring ----------

const norm = (s: string) => s.replace(/\s+$/, '');

/**
 * Find `quote` as a contiguous block in `fileLines`; pick the occurrence nearest `origStart` (ties: earlier).
 * Returns 1-based inclusive range or null if the quote is gone. Trailing whitespace is ignored.
 */
export function reanchor(
  quote: string[],
  fileLines: string[],
  origStart: number,
): { start: number; end: number } | null {
  if (quote.length === 0 || quote.length > fileLines.length) return null;
  const q = quote.map(norm);
  const f = fileLines.map(norm);
  let best: number | null = null;
  for (let i = 0; i + q.length <= f.length; i++) {
    let ok = true;
    for (let j = 0; j < q.length; j++) {
      if (f[i + j] !== q[j]) {
        ok = false;
        break;
      }
    }
    if (!ok) continue;
    const start = i + 1;
    if (best === null || Math.abs(start - origStart) < Math.abs(best - origStart)) best = start;
  }
  return best === null ? null : { start: best, end: best + q.length - 1 };
}

export type Computed = Pick<
  Comment,
  'outdated' | 'lines_changed_since_sent' | 'current_start_line' | 'current_end_line'
>;

/**
 * Server-side evaluation after a snapshot (reference). `file` is the text of `anchor.path` at the latest
 * snapshot (undefined if missing); `latestTurn` its turn number.
 */
export function evaluateComment(
  c: Pick<Comment, 'anchor' | 'quote' | 'status' | 'sent_in_turn'>,
  file: string | undefined,
  latestTurn: number,
): Computed {
  const a = c.anchor;
  if (a.side === 'old') {
    return { outdated: false, lines_changed_since_sent: false, current_start_line: a.start_line, current_end_line: a.end_line };
  }
  const lines = file === undefined ? [] : file.split('\n');
  const evaluated = c.status !== 'pending' && c.sent_in_turn !== null && latestTurn >= c.sent_in_turn;
  const r = file === undefined ? null : reanchor(c.quote, lines, a.start_line);
  return {
    outdated: r === null,
    lines_changed_since_sent: evaluated && r === null,
    current_start_line: r ? r.start : null,
    current_end_line: r ? r.end : null,
  };
}

export const hasMoved = (c: Comment) =>
  !c.outdated && c.current_start_line !== null && c.current_start_line !== c.anchor.start_line;

// ---------- display placement ----------

export interface ViewSnapshot {
  /** Commit sha of the view's `to` side, or "live". */
  snapshot: string;
  /** True for the live working tree and for the newest turn (server `current_*` apply). */
  latest: boolean;
}

/** Line (on the comment's side) under which the comment renders in this view; null = not placeable here. */
export function displayEnd(c: Comment, v: ViewSnapshot): number | null {
  const a = c.anchor;
  if (a.side === 'old') return a.end_line;
  if (v.latest) return c.current_end_line ?? a.end_line; // quote gone: best effort at the original line
  return v.snapshot === a.snapshot ? a.end_line : null;
}

export function displayRange(c: Comment, v: ViewSnapshot): { start: number; end: number } | null {
  const a = c.anchor;
  if (a.side === 'old') return { start: a.start_line, end: a.end_line };
  if (v.latest) {
    return c.current_start_line !== null && c.current_end_line !== null
      ? { start: c.current_start_line, end: c.current_end_line }
      : { start: a.start_line, end: a.end_line };
  }
  return v.snapshot === a.snapshot ? { start: a.start_line, end: a.end_line } : null;
}

/** Comments rendered inline in this view, grouped by `path:side:endLine` (same key shape as `anchorKey`). */
export function commentsByLine(cs: Comment[], v: ViewSnapshot): Map<string, Comment[]> {
  const m = new Map<string, Comment[]>();
  for (const c of cs) {
    const end = displayEnd(c, v);
    if (end === null) continue;
    const k = `${c.anchor.path}:${c.anchor.side}:${end}`;
    const l = m.get(k);
    if (l) l.push(c);
    else m.set(k, [c]);
  }
  return m;
}
