// Small fuzzy subsequence matcher with word-boundary / consecutive bonuses.

export interface FuzzyMatch {
  score: number;
  /** Matched character indices in the haystack (for highlighting). */
  indices: number[];
}

const isBoundary = (c: string) => /[\s/_\-.:>#@]/.test(c);

/** First place `q` occurs contiguously at the start of a word of `t` (lowercased `text`); `whole` = that word ends there too. */
function wordRun(q: string, t: string, text: string): { at: number; whole: boolean } | null {
  let best: { at: number; whole: boolean } | null = null;
  for (let i = t.indexOf(q); i >= 0; i = t.indexOf(q, i + 1)) {
    if (i > 0 && !isBoundary(text[i - 1])) continue;
    const end = i + q.length;
    const whole = end >= t.length || isBoundary(text[end]);
    if (!best || (whole && !best.whole)) best = { at: i, whole };
    if (whole) break;
  }
  return best;
}

export function fuzzyMatch(query: string, text: string): FuzzyMatch | null {
  if (!query) return { score: 0, indices: [] };
  const q = query.toLowerCase();
  const t = text.toLowerCase();
  const indices: number[] = [];
  let score = 0;
  let ti = 0;
  let prev = -2;
  for (let qi = 0; qi < q.length; qi++) {
    const idx = t.indexOf(q[qi], ti);
    if (idx < 0) return null;
    let s = 1;
    if (idx === prev + 1) s += 5; // consecutive
    if (idx === 0 || isBoundary(text[idx - 1])) s += 4; // word start
    if (text[idx] === query[qi]) s += 1; // case match
    s -= Math.min(3, (idx - ti) * 0.2); // gap penalty
    score += s;
    indices.push(idx);
    prev = idx;
    ti = idx + 1;
  }
  // Prefer shorter haystacks and earlier first match.
  score -= text.length * 0.02 + indices[0] * 0.1;
  if (t === q) score += 20;
  else if (t.startsWith(q)) score += 8;
  // A contiguous run at a word start beats a scattered match: whole word ("prs" in "Go to PRs") > word prefix.
  const w = wordRun(q, t, text);
  if (w) {
    score += w.whole ? 30 : 15;
    return { score, indices: Array.from({ length: q.length }, (_, i) => w.at + i) };
  }
  return { score, indices };
}

export function fuzzyFilter<T>(
  items: T[],
  query: string,
  text: (item: T) => string,
  limit = 100,
): Array<{ item: T; match: FuzzyMatch }> {
  const out: Array<{ item: T; match: FuzzyMatch; i: number }> = [];
  items.forEach((item, i) => {
    const m = fuzzyMatch(query, text(item));
    if (m) out.push({ item, match: m, i });
  });
  if (query) out.sort((a, b) => b.match.score - a.match.score || a.i - b.i);
  return out.slice(0, limit);
}

export interface FieldMatch {
  score: number;
  /** Index into the `fields` array of the field that matched best. */
  field: number;
  /** Matched character indices within that field. */
  indices: number[];
}

/** Match `query` against several fields and return the best one (so highlighting can follow the field that matched). */
export function fuzzyBest(query: string, fields: readonly string[]): FieldMatch | null {
  if (!query) return { score: 0, field: 0, indices: [] };
  let best: FieldMatch | null = null;
  fields.forEach((text, field) => {
    const m = fuzzyMatch(query, text);
    if (m && (!best || m.score > best.score)) best = { score: m.score, field, indices: m.indices };
  });
  return best;
}

/** Like `fuzzyFilter`, but each item has several fields; the result says which field matched and where. */
export function fuzzyFilterFields<T>(
  items: T[],
  query: string,
  fields: (item: T) => readonly string[],
  limit = 100,
): Array<{ item: T; match: FieldMatch }> {
  const out: Array<{ item: T; match: FieldMatch; i: number }> = [];
  items.forEach((item, i) => {
    const m = fuzzyBest(query, fields(item));
    if (m) out.push({ item, match: m, i });
  });
  if (query) out.sort((a, b) => b.match.score - a.match.score || a.i - b.i);
  return out.slice(0, limit);
}

/** Split `text` into runs, flagging the characters at `indices` as matched (for highlighting). */
export function highlightRuns(text: string, indices: readonly number[]): Array<{ text: string; hit: boolean }> {
  const hit = new Set(indices);
  const runs: Array<{ text: string; hit: boolean }> = [];
  for (let i = 0; i < text.length; i++) {
    const h = hit.has(i);
    const last = runs[runs.length - 1];
    if (last && last.hit === h) last.text += text[i];
    else runs.push({ text: text[i], hit: h });
  }
  return runs;
}
