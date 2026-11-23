import { describe, expect, it } from 'vitest';
import { buildBlocks, type Block } from './transcriptblocks';
import type { TranscriptEntry } from './types';

let seq = 0;
const base = () => ({ seq: ++seq, task_id: 'T1', session_id: 'S', ts: '2026-11-13T00:00:00Z' });
const user = (text: string, queued = false): TranscriptEntry =>
  ({ ...base(), type: 'user_message', text, queued, withdrawn: false, steered: false }) as TranscriptEntry;
const text = (t: string): TranscriptEntry => ({ ...base(), type: 'assistant_text', message_id: `m${seq}`, text: t, partial: false });
const use = (id: string, name: string, input: unknown): TranscriptEntry => ({ ...base(), type: 'tool_use', tool_use_id: id, name, input, parent_tool_use_id: null });
const res = (id: string): TranscriptEntry => ({ ...base(), type: 'tool_result', tool_use_id: id, ok: true, summary: 'ok', parent_tool_use_id: null });
const status = (): TranscriptEntry => ({ ...base(), type: 'agent_status', status: 'done', reason: 'demo' });

/** One line per block: `user:…`, `text:…`, `tool:Name`, or the entry type. */
const shape = (bs: Block[]) =>
  bs.map((b) =>
    b.kind === 'tool' ? `tool:${b.use.name}` : b.e.type === 'assistant_text' ? `text:${b.e.text}` : b.e.type === 'user_message' ? `user:${b.e.text}` : b.e.type,
  );

describe('buildBlocks', () => {
  it('draws everything in order: tools with their results, the status entry where the daemon put it', () => {
    const entries = [user('go'), text('Looking.'), use('t1', 'Bash', {}), res('t1'), text('Done.'), status(), user('next')];
    expect(shape(buildBlocks(entries))).toEqual(['user:go', 'text:Looking.', 'tool:Bash', 'text:Done.', 'agent_status', 'user:next']);
  });

  it('draws an old set_status call where it was made', () => {
    const entries = [user('go'), use('t1', 'mcp__orochi__set_status', { status: 'done', reason: 'x' }), res('t1'), text('Done.')];
    expect(shape(buildBlocks(entries))).toEqual(['user:go', 'tool:mcp__orochi__set_status', 'text:Done.']);
  });

  it('leaves out held messages and keeps orphan results', () => {
    const entries = [user('held', true), res('nope')];
    expect(shape(buildBlocks(entries))).toEqual(['tool_result']);
  });
});
