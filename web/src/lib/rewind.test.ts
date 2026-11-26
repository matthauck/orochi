import { describe, expect, it } from 'vitest';
import { isPoint, isRewound, pointLabel, pointNumbers, points, pointWhen, rewindSummary, rewindsHolding, rewindsOf, shownWithRewinds } from './rewind';
import type { TranscriptEntry } from './types';

const base = (seq: number) => ({ seq, task_id: 'T', session_id: null, ts: '' });
const um = (seq: number, text: string, extra: Record<string, unknown> = {}) =>
  ({ ...base(seq), type: 'user_message', text, queued: false, ...extra }) as TranscriptEntry;
const said = (seq: number) => ({ ...base(seq), type: 'assistant_text', message_id: `m${seq}`, text: 'ok', partial: false }) as TranscriptEntry;
const rw = (seq: number, from_seq: number, to_seq: number, turn = 1, code = false) =>
  ({ ...base(seq), type: 'rewind', from_seq, to_seq, turn, code }) as TranscriptEntry;

// 1 a, 2 ok, 3 b, 4 ok, 5 rewind(3..4), 6 c, 7 ok, 8 rewind(1..7)
const list = [um(1, 'a'), said(2), um(3, 'b'), said(4), rw(5, 3, 4), um(6, 'c'), said(7), rw(8, 1, 7, 0, true)];

describe('rewound ranges', () => {
  const rws = rewindsOf(list);
  it('finds the rewinds holding an entry, outermost first', () => {
    expect(rewindsHolding(3, rws).map((r) => r.seq)).toEqual([8, 5]);
    expect(rewindsHolding(6, rws).map((r) => r.seq)).toEqual([8]);
    expect(rewindsHolding(8, rws)).toEqual([]);
    expect(isRewound(5, rws)).toBe(true);
    expect(isRewound(8, rws)).toBe(false);
  });
  it('shows an entry only when every rewind holding it is open', () => {
    expect(shownWithRewinds(3, rws, {})).toBe(false);
    expect(shownWithRewinds(3, rws, { 8: true })).toBe(false);
    expect(shownWithRewinds(3, rws, { 8: true, 5: true })).toBe(true);
    expect(shownWithRewinds(6, rws, { 8: true })).toBe(true);
    expect(shownWithRewinds(8, rws, {})).toBe(true);
  });
  it('summarizes a range', () => {
    expect(rewindSummary(rws[0], list)).toBe('Rewound 1 message · back to turn 1');
    expect(rewindSummary(rws[1], list)).toBe('Rewound 3 messages · back to the start, files restored');
  });
});

describe('points', () => {
  it('are delivered messages that started a turn; rewound ones only for forks', () => {
    expect(isPoint(um(1, 'x', { queued: true }))).toBe(false);
    expect(isPoint(um(1, 'x', { withdrawn: true }))).toBe(false);
    expect(isPoint(um(1, 'x', { steered: true }))).toBe(false);
    expect(isPoint(said(2))).toBe(false);
    const more = [...list, um(9, 'd'), said(10)];
    expect(points(more, true).map((e) => e.seq)).toEqual([9]);
    expect(points(more, false).map((e) => e.seq)).toEqual([9, 6, 3, 1]);
    expect(points(undefined, true)).toEqual([]);
  });
  it('are numbered oldest first, rewound ones included', () => {
    const n = pointNumbers([...list, um(9, 'd')]);
    expect([...n.entries()]).toEqual([[1, 1], [3, 2], [6, 3], [9, 4]]);
  });
  it('say when: clock time, the date when not today, and how long ago', () => {
    const now = new Date(2026, 10, 25, 15, 30).getTime();
    const at = (...a: [number, number, number, number, number]) => new Date(...a).toISOString();
    expect(pointWhen(at(2026, 10, 25, 15, 30), now + 20_000)).toBe('15:30 · just now');
    expect(pointWhen(at(2026, 10, 25, 15, 28), now)).toBe('15:28 · 2m ago');
    expect(pointWhen(at(2026, 10, 25, 9, 5), now)).toBe('09:05 · 6h ago');
    expect(pointWhen(at(2026, 10, 23, 14, 0), now)).toBe('Nov 23, 14:00 · 2d ago');
    expect(pointWhen(at(2025, 11, 31, 8, 0), now)).toBe('Dec 31 2025, 08:00 · 329d ago');
    expect(pointWhen('nope', now)).toBe('');
  });
  it('label is the first line, cut', () => {
    expect(pointLabel('\n  fix it \nmore')).toBe('fix it');
    expect(pointLabel('')).toBe('(attachments only)');
    expect(pointLabel('x'.repeat(100), 10)).toBe('xxxxxxxxx…');
  });
});
