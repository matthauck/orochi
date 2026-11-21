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
  // Precedence lives in the daemon (TaskStatus::derive); here only the rendering of `status`.
  const t = (x: Partial<TaskView>) => ({ archived_at: null, done_at: null, pending_permissions: 0, agent_state: 'idle', status: 'idle', ...x }) as TaskView;
  it('renders each status', () => {
    expect(taskSignal(t({ status: 'waiting_on_ci', agent_state: 'running' }))).toMatchObject({ text: 'waiting on CI', live: true });
    expect(taskSignal(t({ status: 'running', agent_state: 'running' }))).toMatchObject({ text: 'running', live: true });
    expect(taskSignal(t({ status: 'done' }))!.text).toBe('done');
    expect(taskSignal(t({ status: 'ready' }))).toMatchObject({ text: 'ready for review', tone: 'ok' });
    expect(taskSignal(t({ status: 'review_submitted' }))).toMatchObject({ text: 'review submitted', tone: 'dim' });
    expect(taskSignal(t({ status: 'your_verdict' }))).toMatchObject({ text: 'your verdict', tone: 'warn' });
    expect(taskSignal(t({ status: 'waiting_on_author' }))).toMatchObject({ text: 'waiting on author', tone: 'dim' });
    expect(taskSignal(t({ status: 'unpushed' }))).toMatchObject({ text: 'ready to push', tone: 'warn' });
    expect(taskSignal(t({ status: 'no_pr' }))).toMatchObject({ text: 'ready for PR', tone: 'warn' });
    expect(taskSignal(t({ status: 'in_review' }))).toMatchObject({ text: 'waiting on review', tone: 'dim' });
    expect(taskSignal(t({ status: 'approved' }))).toMatchObject({ text: 'approved', tone: 'ok' });
    expect(taskSignal(t({ status: 'ci_failed' }))).toMatchObject({ text: 'CI failed', tone: 'err' });
    expect(taskSignal(t({ status: 'conflicts' }))).toMatchObject({ text: 'merge conflict', tone: 'err' });
    expect(taskSignal(t({ status: 'changes_requested' }))).toMatchObject({ text: 'changes requested', tone: 'warn' });
    expect(taskSignal(t({ status: 'merged' }))).toMatchObject({ text: 'merged', tone: 'merged' });
    expect(taskSignal(t({ status: 'idle' }))!.text).toBe('idle');
    expect(taskSignal(t({ status: 'new', agent_state: null }))).toBeNull();
  });
  it('words approvals and the starting phase', () => {
    expect(taskSignal(t({ status: 'needs_approval', pending_permissions: 2 }))!.text).toBe('2 need approval');
    expect(taskSignal(t({ status: 'needs_approval', pending_permissions: 1 }), 1)!.text).toBe('has a question');
    expect(taskSignal(t({ status: 'needs_approval', pending_permissions: 2 }), 1)!.text).toBe('2 need approval');
    expect(taskSignal(t({ status: 'starting', agent_state: null, starting: 'worktree' }))).toMatchObject({ text: 'preparing worktree', live: true });
  });
  it('uses the verdict reason as tooltip', () => {
    expect(taskSignal(t({ status: 'needs_input', agent_status: 'needs_input', agent_status_reason: 'wants a go-ahead' }))).toMatchObject({ text: 'waiting for you', tone: 'warn', title: 'wants a go-ahead' });
    expect(taskSignal(t({ status: 'blocked', agent_status: 'blocked', agent_status_reason: 'no access' }))).toMatchObject({ text: 'blocked', tone: 'err', title: 'no access' });
    expect(taskSignal(t({ status: 'waiting', agent_status: 'waiting', agent_status_reason: 'CI running' }))).toMatchObject({ text: 'waiting', tone: 'dim', title: 'CI running' });
  });
});

describe('taskSignal with sub-work', () => {
  const w = (status: string) => ({ id: 'x', label: 'x', backgrounded: true, status, started_at: '2026-01-01T00:00:00Z', tool_uses: 0 });
  const t = (x: Partial<TaskView>) => ({ archived_at: null, done_at: null, pending_permissions: 0, agent_state: 'idle', status: 'idle', ...x }) as TaskView;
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
