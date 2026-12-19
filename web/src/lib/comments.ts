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

/** Commit shas are shown with this many characters in steering messages. */
export const SHA_LEN = 12;
const shortSha = (s: string) => s.slice(0, SHA_LEN);

export const COMMENT_HEADER = (n: number) =>
  `Review comments on your changes (${n}):`;

/**
 * Compose the single steering message. Format is specified in docs/api-m2.md ("Message format").
 * `baseCommit` is the task's base commit, named for old-side comments.
 */
export function composeMessage(
  comments: Array<Pick<Comment, 'anchor' | 'body' | 'created_at' | 'id' | 'reply_to' | 'quote' | 'report_item'>>,
  note?: string,
  baseCommit?: string | null,
): string {
  const sorted = sortForSend(comments);
  const parts = [COMMENT_HEADER(sorted.length)];
  for (const c of sorted) {
    const a = c.anchor;
    const place =
      a.side === 'old'
        ? baseCommit
          ? `(old side, base ${shortSha(baseCommit)})`
          : '(old side)'
        : a.snapshot === 'live'
          ? '@ working tree'
          : `@ ${shortSha(a.snapshot)}`;
    const reply = c.reply_to ? ` (reply to [c:${c.reply_to}])` : '';
    const what = c.report_item ? `report item [r:${c.report_item}] ${JSON.stringify(c.quote[0] ?? '')}` : `${a.path}:${rangeLabel(a)} ${place}`;
    parts.push(`[c:${c.id}] ${what}${reply}\n${c.body.trim()}`);
  }
  const n = (note ?? '').trim();
  if (n) parts.push(`Overall:\n${n}`);
  return parts.join('\n\n');
}

// ---------- [c:<id>] references in transcript text ----------

export type RefPart = { text: string } | { ref: string } | { item: string };

/** Split text into plain runs, `[c:<id>]` comment references and `[r:<id>]` report item references. */
export function splitCommentRefs(text: string): RefPart[] {
  const out: RefPart[] = [];
  let last = 0;
  for (const m of text.matchAll(/\[([cr]):([A-Za-z0-9_-]+)\]/g)) {
    const i = m.index ?? 0;
    if (i > last) out.push({ text: text.slice(last, i) });
    out.push(m[1] === 'c' ? { ref: m[2] } : { item: m[2] });
    last = i + m[0].length;
  }
  if (last < text.length) out.push({ text: text.slice(last) });
  return out;
}

/** `loader.rs:14-15` for a comment (basename + range, as sent); `comment` when it is unknown. */
export function commentChipLabel(c: Pick<Comment, 'anchor' | 'quote' | 'report_item'> | undefined): string {
  if (!c) return 'comment';
  if (c.report_item) return `report: ${clip(c.quote[0] ?? 'item', 40)}`;
  const base = c.anchor.path.split('/').pop() || c.anchor.path;
  return `${base}:${rangeLabel(c.anchor)}`;
}

const clip = (s: string, n: number) => (s.length > n ? `${s.slice(0, n - 1)}…` : s);

/** A comment on a report item, not on diff lines. */
export const isReportComment = (c: Pick<Comment, 'report_item'>) => !!c.report_item;
/** The comments a diff view shows (on lines, not on report items). */
export const lineComments = <T extends Pick<Comment, 'report_item'>>(cs: readonly T[]): T[] => cs.filter((c) => !c.report_item);

/** The reactions the picker offers (GitHub's set). Any emoji works on the wire. */
export const QUICK_REACTIONS = ['👍', '👎', '😄', '🎉', '😕', '❤️', '🚀', '👀'] as const;

/** The reaction list after the user toggles `emoji` on a comment. */
export const toggleReaction = (rs: readonly string[] | undefined, emoji: string): string[] =>
  (rs ?? []).includes(emoji) ? (rs ?? []).filter((r) => r !== emoji) : [...(rs ?? []), emoji];

/** Tool names (with or without the MCP prefix) of the agent's comment reply tool. */
export const isCommentReplyTool = (name: string) => name === 'comment_reply' || name === 'mcp__orochi__comment_reply';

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

/** Resolved itself, or a reply in a thread whose parent was resolved (agent replies stay `sent`). */
export const isThreadResolved = (c: Comment, all: readonly Comment[]) =>
  c.status === 'resolved' || (c.reply_to !== null && all.find((p) => p.id === c.reply_to)?.status === 'resolved');

/** What `[ c` / `] c` visit, in diff order (file order, then line): comments placeable in this view,
 *  minus resolved threads unless `showResolved`. Works from data, so comments in folded files count. */
export function stepTargets(cs: readonly Comment[], v: ViewSnapshot, filePaths: readonly string[], showResolved: boolean): Comment[] {
  const idx = (p: string) => { const i = filePaths.indexOf(p); return i < 0 ? filePaths.length : i; };
  return cs
    .filter((c) => !c.report_item && displayEnd(c, v) !== null && (showResolved || !isThreadResolved(c, cs)))
    .sort((a, b) =>
      idx(a.anchor.path) - idx(b.anchor.path) ||
      a.anchor.path.localeCompare(b.anchor.path) ||
      (displayEnd(a, v) ?? 0) - (displayEnd(b, v) ?? 0) ||
      (a.created_at < b.created_at ? -1 : a.created_at > b.created_at ? 1 : 0));
}
