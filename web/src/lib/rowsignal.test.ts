import { describe, expect, it } from 'vitest';
import { prSignal, taskSignal } from './rowsignal';
import type { PrView, TaskView } from './types';

const pr = (reasons: string[], extra: Record<string, unknown> = {}) =>
  ({ ci_state: 'none', draft: false, signals: { reasons, new_comments: 2 }, ...extra }) as unknown as PrView;

describe('prSignal', () => {
  it('shows only the most urgent reason and folds the rest', () => {
    const s = prSignal(pr(['approved', 'ci_failed', 'new_comments']), null)!;
    expect(s.text).toBe('CI failed');
    expect(s.tone).toBe('err');
    expect(s.more).toBe(2);
    expect(s.title).toContain('approved');
  });
  it('falls back to the inbox reason, then CI, then draft', () => {
    expect(prSignal(pr([]), { reason: 'approved' } as never)!.text).toBe('approved');
    expect(prSignal(pr([], { ci_state: 'failure' }), null)!.text).toBe('CI failed');
    expect(prSignal(pr([], { draft: true }), null)!.text).toBe('draft');
    expect(prSignal(pr([]), null)).toBeNull();
  });
});

describe('taskSignal', () => {
  const t = (x: Partial<TaskView>) => ({ archived_at: null, done_at: null, pending_permissions: 0, agent_state: 'idle', ...x }) as TaskView;
  it('prioritises done, then pending approvals, then agent state', () => {
    expect(taskSignal(t({ done_at: 'x', pending_permissions: 2 }))!.text).toBe('done');
    expect(taskSignal(t({ pending_permissions: 2 }))!.text).toBe('2 need approval');
    expect(taskSignal(t({ pending_permissions: 1 }), 1)!.text).toBe('has a question');
    expect(taskSignal(t({ pending_permissions: 2 }), 1)!.text).toBe('2 need approval');
    expect(taskSignal(t({ agent_state: 'running' }))!.live).toBe(true);
    expect(taskSignal(t({ agent_state: null }))).toBeNull();
  });
});

describe('taskSignal with sub-work', () => {
  const w = (status: string) => ({ id: 'x', label: 'x', backgrounded: true, status, started_at: '2026-01-01T00:00:00Z', tool_uses: 0 });
  const t = (x: Partial<TaskView>) => ({ archived_at: null, done_at: null, pending_permissions: 0, agent_state: 'idle', ...x }) as TaskView;
  it('marks an idle task whose sub-work still runs', () => {
    const s = taskSignal(t({ activity: { subagents: [w('running'), w('running')], background: [w('running')] } as never }))!;
    expect(s.text).toBe('idle');
    expect(s.sub).toBe('2 agents · 1 bg');
    expect(s.subFull).toBe('2 subagents · 1 background');
  });
  it('has no marker when nothing runs', () => {
    expect(taskSignal(t({ activity: { subagents: [w('done')], background: [] } as never }))!.sub).toBeUndefined();
    expect(taskSignal(t({}))!.sub).toBeUndefined();
  });
});
