import { describe, expect, it } from 'vitest';
import { activityLabel, activityOf, elapsedSeconds, formatSeconds, thoughtLabel } from './activity';
import type { TranscriptEntry } from './types';

let seq = 0;
function e(rest: Record<string, unknown>, ts = '2026-01-01T00:00:10Z'): TranscriptEntry {
  return { seq: ++seq, task_id: 'T', session_id: 'S', ts, ...rest } as TranscriptEntry;
}
const user = (queued = false) => e({ type: 'user_message', text: 'go', queued });
const text = (partial: boolean) => e({ type: 'assistant_text', message_id: 'm', text: 'hi', partial });
const think = (partial: boolean) => e({ type: 'thinking', text: '', partial });
const use = (id: string, name = 'Bash', ts?: string) => e({ type: 'tool_use', tool_use_id: id, name, input: {} }, ts);
const res = (id: string) => e({ type: 'tool_result', tool_use_id: id, ok: true, summary: '' });

describe('activityOf', () => {
  it('is none unless the agent is running', () => {
    for (const s of ['idle', 'waiting_permission', 'waiting_input', 'errored', 'stopped', null] as const) {
      expect(activityOf(s, [user()]).kind).toBe('none');
    }
  });
  it('thinks before any output, with or without entries', () => {
    expect(activityOf('running', [])).toEqual({ kind: 'thinking', since: null });
    expect(activityOf('running', [user()])).toEqual({ kind: 'thinking', since: '2026-01-01T00:00:10Z' });
  });
  it('is none while text streams, thinking again once it is final', () => {
    expect(activityOf('running', [user(), text(true)]).kind).toBe('none');
    expect(activityOf('running', [user(), text(false)]).kind).toBe('thinking');
  });
  it('shows thinking during a thinking block, and ignores trailing system notes', () => {
    expect(activityOf('running', [user(), think(true)]).kind).toBe('thinking');
    expect(activityOf('running', [user(), text(true), e({ type: 'system', level: 'info', text: 'x' })]).kind).toBe('none');
  });
  it('shows the tool in flight, then thinking between tool calls', () => {
    expect(activityOf('running', [user(), use('a', 'Grep', '2026-01-01T00:00:20Z')])).toEqual({
      kind: 'tool', name: 'Grep', since: '2026-01-01T00:00:20Z',
    });
    expect(activityOf('running', [user(), use('a'), res('a')]).kind).toBe('thinking');
  });
  it('handles parallel tools: still running while one is unresolved', () => {
    const a = activityOf('running', [user(), use('a', 'Read'), use('b', 'Grep'), res('b')]);
    expect(a).toMatchObject({ kind: 'tool', name: 'Read' });
  });
  it('ignores unresolved tools from before the current turn, but not before a queued steer', () => {
    expect(activityOf('running', [user(), use('old'), user(), text(false)]).kind).toBe('thinking');
    expect(activityOf('running', [user(), use('a'), user(true)])).toMatchObject({ kind: 'tool', name: 'Bash' });
  });
  it('is none while a permission prompt waits, thinking once it is decided', () => {
    const p = (decision: 'allow' | null) => e({ type: 'permission_prompt', permission_id: 'p', tool: 'Bash', input: {}, decision });
    expect(activityOf('running', [user(), p(null)]).kind).toBe('none');
    expect(activityOf('running', [user(), use('a'), p('allow')])).toMatchObject({ kind: 'tool' });
  });
});

describe('labels', () => {
  const t0 = Date.parse('2026-01-01T00:00:00Z');
  it('formats elapsed time', () => {
    expect(elapsedSeconds('2026-01-01T00:00:00Z', t0 + 4500)).toBe(4);
    expect(elapsedSeconds('2026-01-01T00:00:00Z', t0 - 5000)).toBe(0);
    expect(elapsedSeconds(null)).toBeNull();
    expect(elapsedSeconds('nope')).toBeNull();
    expect(formatSeconds(7)).toBe('7s');
    expect(formatSeconds(65)).toBe('1m 05s');
  });
  it('builds indicator labels', () => {
    const now = t0 + 12_000;
    expect(activityLabel({ kind: 'thinking', since: '2026-01-01T00:00:00Z' }, now)).toBe('Thinking… 12s');
    expect(activityLabel({ kind: 'tool', name: 'Bash', since: '2026-01-01T00:00:00Z' }, now)).toBe('Running Bash… 12s');
    expect(activityLabel({ kind: 'thinking', since: null }, now)).toBe('Thinking…');
    expect(activityLabel({ kind: 'none' })).toBe('');
  });
  it('builds thinking headers', () => {
    expect(thoughtLabel({ partial: true })).toBe('Thinking');
    expect(thoughtLabel({ partial: false, duration_ms: 12_400 })).toBe('Thought for 12s');
    expect(thoughtLabel({ partial: false, duration_ms: 200 })).toBe('Thought briefly');
    expect(thoughtLabel({ partial: false })).toBe('Thought');
  });
});
