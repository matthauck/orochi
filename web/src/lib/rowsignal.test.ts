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
  it('a running agent held in ci_status reads waiting on CI', () => {
    expect(taskSignal(t({ agent_state: 'running', waiting_on: 'ci' }))).toMatchObject({ text: 'waiting on CI', live: true });
    expect(taskSignal(t({ agent_state: 'running' }))!.text).not.toBe('waiting on CI');
  });
  it('prioritises done, then pending approvals, then agent state', () => {
    expect(taskSignal(t({ done_at: 'x', pending_permissions: 2 }))!.text).toBe('done');
    expect(taskSignal(t({ pending_permissions: 2 }))!.text).toBe('2 need approval');
    expect(taskSignal(t({ pending_permissions: 1 }), 1)!.text).toBe('has a question');
    expect(taskSignal(t({ pending_permissions: 2 }), 1)!.text).toBe('2 need approval');
    expect(taskSignal(t({ agent_state: 'running' }))!.live).toBe(true);
    expect(taskSignal(t({ agent_state: null }))).toBeNull();
  });
  it('shows the agent status after the permission checks, with the reason as tooltip', () => {
    expect(taskSignal(t({ agent_status: 'needs_input', agent_status_reason: 'wants a go-ahead', agent_state: 'waiting_input' }))).toMatchObject({ text: 'waiting for you', tone: 'warn', title: 'wants a go-ahead' });
    expect(taskSignal(t({ agent_status: 'done' }))).toMatchObject({ text: 'ready for review', tone: 'ok' });
    expect(taskSignal(t({ agent_status: 'blocked', agent_status_reason: 'no access' }))).toMatchObject({ text: 'blocked', tone: 'err', title: 'no access' });
    expect(taskSignal(t({ agent_status: 'waiting', agent_status_reason: 'CI running' }))).toMatchObject({ text: 'waiting', tone: 'dim', title: 'CI running' });
    expect(taskSignal(t({ agent_status: 'done', kind: 'review' }))).toMatchObject({ text: 'review submitted', tone: 'dim' });
    expect(taskSignal(t({ agent_status: 'done', kind: 'work' }))!.text).toBe('ready for review');
    expect(taskSignal(t({ agent_status: 'done', ship_state: 'unpushed' }))).toMatchObject({ text: 'ready to push', tone: 'warn' });
    expect(taskSignal(t({ agent_status: 'done', ship_state: 'no_pr' }))).toMatchObject({ text: 'ready for PR', tone: 'warn' });
    expect(taskSignal(t({ agent_status: 'done', ship_state: 'in_review' }))).toMatchObject({ text: 'waiting on review', tone: 'dim' });
    expect(taskSignal(t({ agent_status: 'needs_input', agent_state: 'idle', ship_state: 'merged' }))).toMatchObject({ text: 'merged', tone: 'merged' });
    expect(taskSignal(t({ agent_state: 'running', ship_state: 'merged' }))?.text).toBe('running');
    expect(taskSignal(t({ agent_status: 'done', ship_state: 'approved' }))).toMatchObject({ text: 'approved', tone: 'ok' });
    expect(taskSignal(t({ agent_status: 'done', ship_state: 'ci_failed' }))).toMatchObject({ text: 'CI failed', tone: 'err' });
    expect(taskSignal(t({ agent_status: 'done', ship_state: 'conflicts' }))).toMatchObject({ text: 'merge conflict', tone: 'err' });
    expect(taskSignal(t({ agent_status: 'done', ship_state: 'changes_requested' }))).toMatchObject({ text: 'changes requested', tone: 'warn' });
    expect(taskSignal(t({ agent_status: 'done', kind: 'review', ship_state: 'unpushed' }))!.text).toBe('review submitted');
    // A finished review: my verdict is next.
    expect(taskSignal(t({ agent_status: 'done', kind: 'review', ship_state: 'your_verdict' }))).toMatchObject({ text: 'your verdict', tone: 'warn' });
    expect(taskSignal(t({ agent_status: 'needs_input', ship_state: 'no_pr', agent_state: 'waiting_input' }))!.text).toBe('waiting for you');
    expect(taskSignal(t({ agent_status: 'needs_input', kind: 'review' }))!.text).toBe('waiting for you');
    expect(taskSignal(t({ agent_status: 'done', pending_permissions: 1 }))!.text).toBe('needs approval');
    expect(taskSignal(t({ agent_status: 'done', done_at: 'x' }))!.text).toBe('done');
    expect(taskSignal(t({ agent_status: null }))!.text).toBe('idle');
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
