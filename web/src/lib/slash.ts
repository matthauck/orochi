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

export interface SlashPlacement {
  side: 'above' | 'below';
  /** Fixed-position box (viewport px): `top` when below, `bottom` (from the viewport bottom) when above. */
  top?: number;
  bottom?: number;
  left: number;
  width: number;
  maxHeight: number;
}

/**
 * Where a popup anchored to `anchor` (a viewport rect) fits: below it when there is room for a
 * useful list (or more room than above), else above; its height is capped to the room on that side
 * so it is never cut off by the viewport (it scrolls instead).
 */
export function slashPlacement(
  anchor: { top: number; bottom: number; left: number; width: number },
  viewportH: number,
  want = 320,
  gap = 6,
  margin = 8,
): SlashPlacement {
  const below = viewportH - anchor.bottom - gap - margin;
  const above = anchor.top - gap - margin;
  const side = below >= Math.min(want, 160) || below >= above ? 'below' : 'above';
  const room = Math.max(80, side === 'below' ? below : above);
  const base = { side, left: anchor.left, width: anchor.width, maxHeight: Math.min(want, room) } as const;
  return side === 'below' ? { ...base, top: anchor.bottom + gap } : { ...base, bottom: viewportH - anchor.top + gap };
}

/** orochi's own `/commands` in a task's message box: handled here, never sent to the agent. */
export const OROCHI_SLASH = [
  { name: 'rewind', description: 'Rewind to before a message (orochi)', command: 'task.rewind' },
  { name: 'fork', description: 'Fork the task from a message (orochi)', command: 'task.fork' },
] as const;

/** The command id when the whole message is one of orochi's `/commands`, else null. */
export function orochiSlash(text: string): string | null {
  const t = text.trim();
  return OROCHI_SLASH.find((c) => t === `/${c.name}`)?.command ?? null;
}

/** The agent's completions plus orochi's own commands (which replace an agent command of the same name). */
export function withOrochiSlash(
  c: Completions | null,
  caps?: { slash_commands: boolean; rewind: boolean; fork: boolean },
): Completions {
  // A backend without slash commands gets none of the agent's, and only the orochi ones it can do.
  const own = OROCHI_SLASH.filter((o) => !caps || caps[o.name]).map(({ name, description }) => ({ name, description }));
  const base: Completions = c && (!caps || caps.slash_commands) ? c : { skills: [], commands: [], source: 'scan' };
  const taken = new Set<string>(own.map((o) => o.name));
  return { ...base, commands: [...own, ...base.commands.filter((x) => !taken.has(x.name))] };
}
