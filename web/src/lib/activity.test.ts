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
    expect(activityOf('running', [])).toEqual({ kind: 'thinking', since: null, sub: null });
    expect(activityOf('running', [user()])).toEqual({ kind: 'thinking', since: '2026-01-01T00:00:10Z', sub: null });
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
      kind: 'tool', name: 'Grep', since: '2026-01-01T00:00:20Z', sub: null,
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

describe('activity with sub-work', () => {
  const w = (id: string, kind: 'subagents' | 'background', status = 'running', started_at = '2026-01-01T00:00:05Z') => ({
    kind, work: { id, label: id, backgrounded: kind === 'background', status, started_at, tool_uses: 0 },
  });
  const act = (...ws: ReturnType<typeof w>[]) =>
    ({
      subagents: ws.filter((x) => x.kind === 'subagents').map((x) => x.work),
      background: ws.filter((x) => x.kind === 'background').map((x) => x.work),
    }) as import('./types').SubWorkActivity;
  const nested = (id: string, parent: string) => e({ type: 'tool_use', tool_use_id: id, name: 'Read', input: {}, parent_tool_use_id: parent });

  it('shows an idle agent with running sub-work, and nothing once they are done', () => {
    const a = activityOf('idle', [user()], act(w('b', 'background')));
    expect(a).toEqual({ kind: 'subwork', since: '2026-01-01T00:00:05Z', sub: '1 background' });
    expect(activityLabel(a, Date.parse('2026-01-01T00:00:12Z'))).toBe('1 background running… 7s');
    expect(activityOf('idle', [user()], act(w('b', 'background', 'done'))).kind).toBe('none');
    expect(activityOf('stopped', [user()], undefined).kind).toBe('none');
  });
  it('names sub-work in the running label', () => {
    const a = activityOf('running', [user(), use('t', 'Agent', '2026-01-01T00:00:20Z')], act(w('t', 'subagents'), w('b', 'background')));
    expect(a).toMatchObject({ kind: 'tool', name: 'Agent', sub: '1 subagent · 1 background' });
    expect(activityLabel(a, Date.parse('2026-01-01T00:00:30Z'))).toBe('Waiting for subagent… 10s · 1 subagent · 1 background');
    const b = activityOf('running', [user(), use('x', 'Grep', '2026-01-01T00:00:20Z')], act(w('b', 'background')));
    expect(activityLabel(b, Date.parse('2026-01-01T00:00:21Z'))).toBe('Running Grep… 1s · 1 background');
  });
  it("ignores a subagent's nested calls when picking the agent's current tool", () => {
    // The agent's own call is the Agent; the nested Read (unresolved) must not become "Running Read".
    const es = [user(), use('t', 'Agent'), nested('n', 't')];
    expect(activityOf('running', es)).toMatchObject({ kind: 'tool', name: 'Agent' });
    // After the Agent returns, nested-only tail does not read as streaming either.
    expect(activityOf('running', [user(), text(false), use('t', 'Agent'), nested('n', 't'), res('t')]).kind).toBe('thinking');
  });
});
