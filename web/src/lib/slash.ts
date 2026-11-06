// Pure logic for the `/skill` autocomplete popup in the message box.
import { fuzzyMatch } from './fuzzy';
import type { Completions } from './types';

export interface SlashTrigger {
  /** Index of the `/`. */
  start: number;
  /** Caret position (end of the token being typed). */
  end: number;
  /** Text after the `/` up to the caret. */
  query: string;
}

export interface SlashItem {
  name: string;
  description?: string;
  kind: 'skill' | 'command';
  /** Matched character indices in `name`, for highlighting. */
  indices: number[];
}

/**
 * The `/word` being typed at `caret`, if any: the `/` must start a line or follow whitespace and the
 * token must not contain whitespace or another `/` (so file paths like `/usr/bin` never trigger it).
 */
export function slashTrigger(text: string, caret: number): SlashTrigger | null {
  if (caret < 1 || caret > text.length) return null;
  let i = caret;
  while (i > 0 && !/\s/.test(text[i - 1])) i--;
  if (text[i] !== '/' || i >= caret) return null;
  const query = text.slice(i + 1, caret);
  if (query.includes('/')) return null;
  return { start: i, end: caret, query };
}

/** Skills and commands matching `query`, best first (skills before commands on equal score), at most `limit`. */
export function filterSlash(c: Completions | null | undefined, query: string, limit = 8): SlashItem[] {
  if (!c) return [];
  const all: SlashItem[] = [];
  for (const s of c.skills) all.push({ ...s, kind: 'skill', indices: [] });
  for (const s of c.commands) all.push({ ...s, kind: 'command', indices: [] });
  if (!query) return all.slice(0, limit);
  const scored: Array<{ item: SlashItem; score: number; order: number }> = [];
  all.forEach((item, order) => {
    const m = fuzzyMatch(query, item.name);
    if (m) scored.push({ item: { ...item, indices: m.indices }, score: m.score + (item.kind === 'skill' ? 0.5 : 0), order });
  });
  scored.sort((a, b) => b.score - a.score || a.order - b.order);
  return scored.slice(0, limit).map((s) => s.item);
}

/** Replace the trigger token with `/name ` and report where the caret goes. */
export function acceptSlash(text: string, t: SlashTrigger, name: string): { text: string; caret: number } {
  const after = text.slice(t.end);
  const insert = `/${name}` + (after.startsWith(' ') ? '' : ' ');
  const next = text.slice(0, t.start) + insert + after;
  return { text: next, caret: t.start + insert.length + (after.startsWith(' ') ? 1 : 0) };
}

/** Wrap around: `delta` steps from `index` within `n` items. */
export function moveSelection(index: number, delta: number, n: number): number {
  if (n <= 0) return 0;
  return (((index + delta) % n) + n) % n;
}
