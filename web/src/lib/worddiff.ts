// Word-level changes between a deleted and an added line, so a one-word edit in a long line
// (a paragraph of prose, a long call) shows where it is instead of two solid blocks.
import type { DiffLine } from './types';

/** Half-open [start, end) character ranges of one line that changed. */
export type Ranges = [number, number][];

const TOKEN = /\s+|[\p{L}\p{N}_]+|[^\s\p{L}\p{N}_]/gu;
/** Above this many tokens per side the O(n·m) table is skipped. */
const MAX_TOKENS = 600;

function tokens(s: string): { t: string; at: number }[] {
  return [...s.matchAll(TOKEN)].map((m) => ({ t: m[0], at: m.index }));
}

/**
 * Changed ranges of `a` (old) and `b` (new), or null when the lines are too long or have too
 * little in common for word marks to help (a rewritten line reads better as a whole).
 */
export function wordDiff(a: string, b: string): { old: Ranges; new: Ranges } | null {
  const x = tokens(a);
  const y = tokens(b);
  if (x.length > MAX_TOKENS || y.length > MAX_TOKENS || !x.length || !y.length) return null;
  // LCS table over tokens, filled from the end so the walk below goes forwards.
  const n = x.length, m = y.length;
  const dp = new Uint16Array((n + 1) * (m + 1));
  const at = (i: number, j: number) => i * (m + 1) + j;
  for (let i = n - 1; i >= 0; i--)
    for (let j = m - 1; j >= 0; j--)
      dp[at(i, j)] = x[i].t === y[j].t ? dp[at(i + 1, j + 1)] + 1 : Math.max(dp[at(i + 1, j)], dp[at(i, j + 1)]);
  const keepX = new Array<boolean>(n).fill(false);
  const keepY = new Array<boolean>(m).fill(false);
  let common = 0;
  for (let i = 0, j = 0; i < n && j < m; ) {
    if (x[i].t === y[j].t) {
      keepX[i++] = keepY[j++] = true;
      common += x[i - 1].t.trim() ? x[i - 1].t.length : 0;
    } else if (dp[at(i + 1, j)] >= dp[at(i, j + 1)]) i++;
    else j++;
  }
  // Mostly rewritten: marks everywhere would only add noise.
  const visible = (s: string) => s.replace(/\s+/g, '').length;
  if (common < 0.4 * Math.max(visible(a), visible(b))) return null;
  return { old: ranges(x, keepX), new: ranges(y, keepY) };
}

/** Runs of unkept tokens as ranges; whitespace between two changed words joins them. */
function ranges(toks: { t: string; at: number }[], keep: boolean[]): Ranges {
  const out: Ranges = [];
  for (let i = 0; i < toks.length; i++) {
    if (keep[i]) continue;
    const start = toks[i].at;
    let end = start + toks[i].t.length;
    let words = !!toks[i].t.trim();
    while (i + 1 < toks.length) {
      const next = toks[i + 1];
      const gapThenChange = keep[i + 1] && !next.t.trim() && i + 2 < toks.length && !keep[i + 2];
      if (!keep[i + 1] || gapThenChange) {
        i++;
        end = toks[i].at + toks[i].t.length;
        words ||= !!toks[i].t.trim();
      } else break;
    }
    // A run of only whitespace is not worth marking.
    if (words) out.push([start, end]);
  }
  return out;
}

/** Word ranges for each deleted/added line paired up in a hunk (i-th deletion of a run with i-th addition). */
export function pairRanges(lines: DiffLine[]): Map<DiffLine, Ranges> {
  const out = new Map<DiffLine, Ranges>();
  let dels: DiffLine[] = [];
  let adds: DiffLine[] = [];
  const flush = () => {
    for (let i = 0; i < Math.min(dels.length, adds.length); i++) {
      const d = wordDiff(dels[i].text, adds[i].text);
      if (d) {
        out.set(dels[i], d.old);
        out.set(adds[i], d.new);
      }
    }
    dels = [];
    adds = [];
  };
  for (const l of lines) {
    if (l.kind === 'del') {
      if (adds.length) flush();
      dels.push(l);
    } else if (l.kind === 'add') adds.push(l);
    else flush();
  }
  flush();
  return out;
}

/**
 * Wrap the characters in `ranges` of highlighted (escaped) HTML in `<mark class="wd">`, closing
 * and reopening the mark around tags so the result stays well formed. An entity counts as the
 * one character it stands for.
 */
export function markRanges(html: string, ranges: Ranges): string {
  if (!ranges.length) return html;
  let out = '';
  let pos = 0; // character offset in the plain text
  let r = 0;
  let open = false;
  const inRange = () => r < ranges.length && pos >= ranges[r][0] && pos < ranges[r][1];
  for (let i = 0; i < html.length; ) {
    if (html[i] === '<') {
      const end = html.indexOf('>', i);
      if (end < 0) return html; // not the escaped HTML expected: leave it unmarked
      if (open) {
        out += '</mark>';
        open = false;
      }
      out += html.slice(i, end + 1);
      i = end + 1;
      continue;
    }
    while (r < ranges.length && pos >= ranges[r][1]) r++;
    const want = inRange();
    if (want && !open) {
      out += '<mark class="wd">';
      open = true;
    } else if (!want && open) {
      out += '</mark>';
      open = false;
    }
    let len = 1;
    if (html[i] === '&') {
      const semi = html.indexOf(';', i);
      if (semi > i && semi - i <= 10) len = semi - i + 1;
    }
    out += html.slice(i, i + len);
    i += len;
    pos++;
  }
  if (open) out += '</mark>';
  return out;
}
