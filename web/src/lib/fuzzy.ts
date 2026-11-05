// Small fuzzy subsequence matcher with word-boundary / consecutive bonuses.

export interface FuzzyMatch {
  score: number;
  /** Matched character indices in the haystack (for highlighting). */
  indices: number[];
}

const isBoundary = (c: string) => /[\s/_\-.:>]/.test(c);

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
