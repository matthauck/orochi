import { describe, expect, it } from 'vitest';
import { inPlanMode } from './planmode';
import type { TranscriptEntry } from './types';

let seq = 0;
const base = (session = 's1') => ({ seq: ++seq, task_id: 'T', session_id: session, ts: '2026-01-01T00:00:00Z' });
const use = (id: string, name: string, session?: string): TranscriptEntry =>
  ({ ...base(session), type: 'tool_use', tool_use_id: id, name, input: {} }) as TranscriptEntry;
const res = (id: string, ok: boolean, session?: string): TranscriptEntry =>
  ({ ...base(session), type: 'tool_result', tool_use_id: id, ok, summary: '' }) as TranscriptEntry;

describe('inPlanMode', () => {
  it('is on after an approved EnterPlanMode until a plan is approved', () => {
    expect(inPlanMode([])).toBe(false);
    expect(inPlanMode([use('a', 'EnterPlanMode')])).toBe(false); // still waiting for approval
    expect(inPlanMode([use('a', 'EnterPlanMode'), res('a', false)])).toBe(false); // declined
    const entered = [use('a', 'EnterPlanMode'), res('a', true)];
    expect(inPlanMode(entered)).toBe(true);
    expect(inPlanMode([...entered, use('b', 'ExitPlanMode'), res('b', false)])).toBe(true); // keep planning
    expect(inPlanMode([...entered, use('b', 'ExitPlanMode'), res('b', true)])).toBe(false); // plan approved
  });
  it('resets when a new session starts', () => {
    expect(inPlanMode([use('a', 'EnterPlanMode'), res('a', true), use('r', 'Read', 's2')])).toBe(false);
  });
});
