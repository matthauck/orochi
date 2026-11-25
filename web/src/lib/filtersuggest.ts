// Autocomplete for the list filter input: qualifier keys, then values, for the word being typed.

import { prHost, FILTER_KEYS, IS_VALUES } from './lists';
import { fuzzyMatch } from './fuzzy';
import type { PrView, Repo } from './types';

export interface Suggestion {
  /** Text shown (`is:`, `failing`, ...). */
  label: string;
  /** Full replacement for the word under the caret (`-is:failing`). */
  insert: string;
  /** Short explanation shown dimmed. */
  hint?: string;
  /** Keys keep the caret right after the colon so values can follow; values end with a space. */
  kind: 'key' | 'value';
}
export interface Suggestions {
  /** Offsets of the word being replaced in the raw filter. */
  from: number;
  to: number;
  items: Suggestion[];
}
export interface SuggestData {
  hosts: string[];
  repos: string[];
  authors: string[];
  labels: string[];
  /** Qualifier keys on offer (default: all; the Tasks list filters by host and `is:`). */
  keys?: readonly string[];
  /** `is:` values on offer (default: the PR ones; the Tasks list has its own). */
  isValues?: readonly string[];
}

const KEY_HINT: Record<string, string> = {
  is: 'state: failing, draft, ...', author: 'PR author login', repo: 'owner/repo', label: 'PR label', role: 'your role', host: 'forge host',
};
const ROLE_VALUES = ['author', 'reviewer', 'mentioned', 'watching'];
const IS_HINT: Record<string, string> = {
  draft: 'draft PRs', failing: 'CI failing', passing: 'CI passing', pending: 'CI running', approved: 'approved', changes: 'changes requested',
  unseen: 'unseen activity', seen: 'seen', mine: 'you are the author', review: 'review requested of you', snoozed: 'snoozed',
  conflicts: 'merge conflicts', ready: 'ready to merge', new: 'new comments', muted: 'muted authors',
  watched: 'kept by a watch', open: 'open PRs', closed: 'closed, not merged', merged: 'merged PRs',
  archived: 'archived tasks', archive: 'archived tasks', others: "tasks on others' PRs",
};
/** Hints that read differently for tasks. */
const TASK_IS_HINT: Record<string, string> = { mine: 'your own work (no PR, or your PR)' };

/** Distinct, sorted lists of hosts, repos, authors and labels in the loaded PRs / repos / forges. */
export function suggestData(prs: Record<string, PrView>, repos: readonly Repo[], forgeHosts: readonly string[]): SuggestData {
  const hosts = new Set(forgeHosts.map((h) => h.toLowerCase()));
  const rs = new Set<string>();
  const as = new Map<string, number>();
  const ls = new Set<string>();
  for (const p of Object.values(prs)) {
    hosts.add(prHost(p));
    rs.add(`${p.owner}/${p.repo}`.toLowerCase());
    const a = p.author.toLowerCase();
    as.set(a, (as.get(a) ?? 0) + 1);
    for (const l of p.signals?.labels ?? []) ls.add(l.toLowerCase());
  }
  for (const r of repos) if (r.full_name) rs.add(r.full_name.toLowerCase());
  hosts.delete('');
  return {
    hosts: [...hosts].sort(),
    repos: [...rs].sort(),
    authors: [...as.entries()].sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1)).map(([a]) => a),
    labels: [...ls].sort(),
  };
}

const rank = <T extends { label: string }>(items: T[], q: string, limit: number): T[] => {
  if (!q) return items.slice(0, limit);
  const scored: Array<{ it: T; s: number; i: number }> = [];
  items.forEach((it, i) => {
    const m = fuzzyMatch(q, it.label);
    if (m) scored.push({ it, s: m.score + (it.label.toLowerCase().startsWith(q) ? 20 : 0), i });
  });
  return scored.sort((a, b) => b.s - a.s || a.i - b.i).slice(0, limit).map((x) => x.it);
};

/**
 * Suggestions for the word that ends at `caret` in `raw`. Nothing for an empty word (the input stays quiet
 * until you type) and nothing once the word already equals the single suggestion.
 */
export function suggestFilter(raw: string, caret: number, data: SuggestData, limit = 8): Suggestions | null {
  const to = Math.max(0, Math.min(caret, raw.length));
  let from = to;
  while (from > 0 && !/\s/.test(raw[from - 1])) from--;
  const word = raw.slice(from, to);
  if (!word) return null;
  const m = /^(-?)([a-z]*)(?::(.*))?$/i.exec(word);
  if (!m) return null;
  const neg = m[1];
  const key = m[2].toLowerCase();
  const allKeys = data.keys ?? FILTER_KEYS;
  const hasColon = word.includes(':');
  let items: Suggestion[];
  if (!hasColon) {
    // `is`, `-re`: complete the qualifier key. Plain text that matches no key gets nothing.
    const keys = allKeys.filter((k) => !key || k.startsWith(key) || (key.length >= 2 && !!fuzzyMatch(key, k)));
    items = rank(keys.map((k) => ({ label: `${neg}${k}:`, insert: `${neg}${k}:`, hint: KEY_HINT[k], kind: 'key' as const })), `${neg}${key}`, limit);
  } else {
    if (!allKeys.includes(key)) return null;
    const v = (m[3] ?? '').toLowerCase().replace(/^@/, '');
    const pool: Array<[string, string | undefined]> =
      key === 'is' ? (data.isValues ?? IS_VALUES).map((x) => [x, (data.isValues && TASK_IS_HINT[x]) || IS_HINT[x]])
      : key === 'role' ? ROLE_VALUES.map((x) => [x, undefined])
      : key === 'host' ? data.hosts.map((x) => [x, undefined])
      : key === 'repo' ? data.repos.map((x) => [x, undefined])
      : key === 'label' ? data.labels.map((x) => [x, undefined])
      : data.authors.map((x) => [x, undefined]);
    items = rank(pool.map(([x, hint]) => ({ label: x, insert: `${neg}${key}:${x} `, hint, kind: 'value' as const })), v, limit);
    // Already fully typed: nothing to add.
    if (items.length === 1 && items[0].label === v) return null;
  }
  return items.length ? { from, to, items } : null;
}

/** The filter text with the word replaced by the suggestion; returns the new text and caret. */
export function applySuggestion(raw: string, s: Suggestions, pick: Suggestion): { text: string; caret: number } {
  const text = raw.slice(0, s.from) + pick.insert + raw.slice(s.to);
  return { text, caret: s.from + pick.insert.length };
}
