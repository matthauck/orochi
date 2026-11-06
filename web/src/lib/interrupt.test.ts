import { describe, expect, it } from 'vitest';
import { appendRestored, DoubleKey, queuedOf } from './interrupt';
import type { TranscriptEntry } from './types';

const um = (seq: number, text: string, queued: boolean, withdrawn?: boolean) =>
  ({ seq, task_id: 'T', session_id: null, ts: '', type: 'user_message', text, queued, withdrawn }) as TranscriptEntry;

describe('queuedOf', () => {
  it('keeps only queued, non-withdrawn user messages in order', () => {
    const sys = { seq: 5, task_id: 'T', session_id: null, ts: '', type: 'system', level: 'info', text: 'x' } as TranscriptEntry;
    const list = [um(1, 'a', false), um(2, 'b', true), um(3, 'c', true, true), um(4, 'd', true), sys];
    expect(queuedOf(list)).toEqual([{ seq: 2, text: 'b' }, { seq: 4, text: 'd' }]);
    expect(queuedOf(undefined)).toEqual([]);
  });
});

describe('appendRestored', () => {
  it('separates with a blank line and ignores empties', () => {
    expect(appendRestored('', ['one'])).toBe('one');
    expect(appendRestored('draft\n', ['one', 'two'])).toBe('draft\n\none\n\ntwo');
    expect(appendRestored('  ', [])).toBe('');
  });
});

describe('DoubleKey', () => {
  it('fires on the second press inside the window only', () => {
    const d = new DoubleKey(500);
    expect(d.hit(1000)).toBe(false);
    expect(d.hit(1400)).toBe(true);
    expect(d.hit(1500)).toBe(false); // a third press starts a new pair
    expect(d.hit(2100)).toBe(false); // too late
    expect(d.hit(2300)).toBe(true);
  });
});
