import { describe, expect, it } from 'vitest';
import { applyEvent, emptyState } from './reduce';
import { buildBlocks, type Block } from './transcriptblocks';
import type { TranscriptEntry } from './types';

// The entry sequences the daemon stores for the captured set_status runs
// (crates/orochi-harness/tests/fixtures/status_*.jsonl, see the daemon's api tests).
let seq = 0;
const base = () => ({ seq: ++seq, task_id: 'T1', session_id: 'S', ts: '2026-11-13T00:00:00Z' });
const user = (text: string): TranscriptEntry => ({ ...base(), type: 'user_message', text, queued: false, withdrawn: false, steered: false } as TranscriptEntry);
const text = (t: string, partial = false): TranscriptEntry => ({ ...base(), type: 'assistant_text', message_id: `m${seq}`, text: t, partial });
const use = (id: string, name: string, input: unknown): TranscriptEntry => ({ ...base(), type: 'tool_use', tool_use_id: id, name, input, parent_tool_use_id: null });
const res = (id: string): TranscriptEntry => ({ ...base(), type: 'tool_result', tool_use_id: id, ok: true, summary: 'ok', parent_tool_use_id: null });
const load = (id: string) => use(id, 'ToolSearch', { query: 'select:mcp__orochi__set_status' });
const verdict = (id: string) => use(id, 'mcp__orochi__set_status', { status: 'done', reason: 'demo' });

/** One line per block: `user:…`, `text:…`, `chip`, `tool:Name`. */
const shape = (bs: Block[]) =>
  bs.map((b) =>
    b.kind === 'tool'
      ? b.use.name === 'mcp__orochi__set_status'
        ? 'chip'
        : `tool:${b.use.name}`
      : b.e.type === 'assistant_text'
        ? `text:${b.e.text}`
        : b.e.type === 'user_message'
          ? `user:${b.e.text}`
          : b.e.type,
  );

const cases: Record<string, () => TranscriptEntry[]> = {
  // (a) prose + set_status in one message, then (after claude's "no visible output" nudge) the reply again
  textWithTool: () => [user('go'), text('Clouds are A.'), load('t1'), res('t1'), verdict('t2'), res('t2'), text('Clouds are B.')],
  // (b) set_status, then the final reply
  toolThenText: () => [user('go'), load('t1'), res('t1'), verdict('t2'), res('t2'), text('Clouds are B.')],
  // (c) prose, set_status, more prose
  textToolText: () => [user('go'), text("I'm starting now."), verdict('t2'), res('t2'), text('Clouds are B.')],
  // (d) reply, Stop hook nudge, set_status, a closing line
  stopHook: () => [user('go'), text('Clouds are A.'), verdict('t2'), res('t2'), text("I've marked the task done.")],
};

describe('buildBlocks with set_status', () => {
  for (const [name, mk] of Object.entries(cases)) {
    it(`${name}: every reply shows, the chip last once the turn is over`, () => {
      const entries = mk();
      const texts = entries.filter((e) => e.type === 'assistant_text').map((e) => `text:${(e as { text: string }).text}`);
      const done = shape(buildBlocks(entries, false));
      expect(done.filter((s) => s.startsWith('text:'))).toEqual(texts);
      expect(done[done.length - 1]).toBe('chip');
      expect(done.filter((s) => s === 'chip')).toHaveLength(1);
      // Mid-turn: same prose, the chip held back.
      const running = shape(buildBlocks(entries, true));
      expect(running).toEqual(done.slice(0, -1));
    });
  }

  it('keeps the reply when the entries arrive as streamed events, final text rewritten by seq', () => {
    seq = 0;
    const s = emptyState();
    const push = (entry: TranscriptEntry) => applyEvent(s, { type: 'transcript_appended', entry });
    push(user('go'));
    const a = text('Clouds', true);
    push(a);
    push({ ...a, text: 'Clouds are A.', partial: false } as TranscriptEntry);
    push(verdict('t2'));
    push(res('t2'));
    const b = text('Clouds are', true);
    push(b);
    expect(shape(buildBlocks(s.transcripts.T1, true))).toEqual(['user:go', 'text:Clouds are A.', 'text:Clouds are']);
    push({ ...b, text: 'Clouds are B.', partial: false } as TranscriptEntry);
    expect(shape(buildBlocks(s.transcripts.T1, false))).toEqual(['user:go', 'text:Clouds are A.', 'text:Clouds are B.', 'chip']);
  });

  it('a later user message closes the turn: the chip stays with it', () => {
    const entries = [...cases.toolThenText(), user('next'), text('Sure.')];
    expect(shape(buildBlocks(entries, true))).toEqual(['user:go', 'text:Clouds are B.', 'chip', 'user:next', 'text:Sure.']);
  });
});
