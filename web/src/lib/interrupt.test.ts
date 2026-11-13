import { describe, expect, it } from 'vitest';
import { appendRestored, DoubleKey, queuedOf, refreshAfter, restoreWithSnap, snapBackPrompt } from './interrupt';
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

const at = (seq: number, text: string, partial = false) =>
  ({ seq, task_id: 'T', session_id: null, ts: '', type: 'assistant_text', message_id: 'm' + seq, text, partial }) as TranscriptEntry;
const tool = (seq: number) =>
  ({ seq, task_id: 'T', session_id: null, ts: '', type: 'tool_use', tool_use_id: 't' + seq, name: 'Bash', input: {} }) as TranscriptEntry;

describe('snapBackPrompt', () => {
  it('returns the last prompt when the agent said nothing after it', () => {
    expect(snapBackPrompt([at(1, 'hi'), um(2, 'do it', false)])).toBe('do it');
    expect(snapBackPrompt([um(1, 'do it', false), at(2, '  ')])).toBe('do it');
  });
  it('is null once the agent produced text or ran a tool, or without a prompt', () => {
    expect(snapBackPrompt([um(1, 'do it', false), tool(2)])).toBeNull();
    expect(snapBackPrompt([um(1, 'do it', false), at(2, 'on it', true)])).toBeNull();
    expect(snapBackPrompt([at(1, 'hi')])).toBeNull();
    expect(snapBackPrompt(undefined)).toBeNull();
    expect(snapBackPrompt([um(1, '', false)])).toBeNull();
  });
  it('skips queued and withdrawn messages when finding the last prompt', () => {
    expect(snapBackPrompt([um(1, 'real', false), um(2, 'held', true), um(3, 'taken', true, true)])).toBe('real');
  });
});

describe('restoreWithSnap', () => {
  it('appends held texts then the prompt, only if absent', () => {
    expect(restoreWithSnap('', ['held'], 'prompt')).toBe('held\n\nprompt');
    expect(restoreWithSnap('draft', [], 'prompt')).toBe('draft\n\nprompt');
    expect(restoreWithSnap('my prompt here', [], 'prompt')).toBe('my prompt here');
    expect(restoreWithSnap('x', ['y'], null)).toBe('x\n\ny');
  });
});

describe('refreshAfter', () => {
  const um = (seq: number, queued = false, withdrawn = false) => ({ seq, type: 'user_message', text: 'x', queued, withdrawn }) as never;
  const at = (seq: number, partial = false) => ({ seq, type: 'assistant_text', message_id: 'm', text: 'y', partial }) as never;
  const tool = (seq: number) => ({ seq, type: 'tool_use', tool_use_id: `t${seq}`, name: 'Bash', input: {} }) as never;
  it('resumes just before the last entry', () => {
    expect(refreshAfter([])).toBe(0);
    expect(refreshAfter([um(1), at(2), at(3)])).toBe(2);
  });
  it('re-reads from the latest reply and any text still streaming', () => {
    // The latest reply may still lose its status line once a tool call follows.
    expect(refreshAfter([um(1), at(2), tool(3), tool(4)])).toBe(1);
    // A partial (truncated) text further back is re-read too.
    expect(refreshAfter([um(1), at(2, true), tool(3), at(4), tool(5)])).toBe(1);
    expect(refreshAfter([um(1), at(2), tool(3), at(4), tool(5)])).toBe(3);
  });
  it('re-reads from the oldest message still shown as queued', () => {
    expect(refreshAfter([um(1), at(2), um(3, true), at(4), um(5, true), at(6)])).toBe(2);
    // Withdrawn or delivered ones are settled.
    expect(refreshAfter([um(1), um(3, false, true), at(6)])).toBe(5);
  });
});
