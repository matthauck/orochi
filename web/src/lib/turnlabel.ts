// Labels for turns (diff turn list, transcript turn chips). Pure.

import type { DiffStats, TurnRecord } from './types';

/** "4 files +30 −5" (or "no changes"). */
export function statsText(s: DiffStats | null | undefined): string | null {
  if (!s) return null;
  if (s.files === 0) return 'no changes';
  return `${s.files} file${s.files === 1 ? '' : 's'} +${s.additions} −${s.deletions}`;
}

/** What the turn was about: the user's message that started it, else the agent's summary. */
export const turnTitle = (t: Pick<TurnRecord, 'prompt' | 'summary'> | null | undefined): string | null =>
  t?.prompt?.trim() || t?.summary?.trim() || null;

/**
 * Where each turn ends in the transcript: the index of the last block at or before the turn's
 * snapshot time (`times` are the blocks' timestamps, ascending). Turns before the first block are
 * dropped; several turns can end at the same block.
 */
export function turnEnds(times: string[], turns: Pick<TurnRecord, 'n' | 'created_at'>[]): Map<number, number[]> {
  const out = new Map<number, number[]>();
  const ms = times.map((t) => Date.parse(t));
  for (const t of [...turns].sort((a, b) => a.n - b.n)) {
    const at = Date.parse(t.created_at);
    let i = -1;
    for (let k = 0; k < ms.length && ms[k] <= at; k++) i = k;
    if (i >= 0) out.set(i, [...(out.get(i) ?? []), t.n]);
  }
  return out;
}
