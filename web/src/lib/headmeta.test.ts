import { describe, expect, it } from 'vitest';
import { prStatLine, taskHeadStatus, workSessionOf } from './headmeta';
import type { TaskView } from './types';

const t = (x: Partial<TaskView>) =>
  ({ id: 'x', kind: 'work', archived_at: null, done_at: null, pending_permissions: 0, agent_state: 'idle', status: 'idle', activity: null, turn: 'agent', ...x }) as unknown as TaskView;

describe('taskHeadStatus', () => {
  it('splits the short label from the agent detail', () => {
    const s = taskHeadStatus(t({ agent_status: 'done', status: 'in_review', agent_status_reason: 'client changes in PR #481; CI all green' }))!;
    expect(s.label).toBe('Waiting on review');
    expect(s.detail).toBe('client changes in PR #481; CI all green');
  });
  it('has no detail without a reason, while running, or when finished', () => {
    expect(taskHeadStatus(t({ agent_status: 'done', agent_status_reason: '  ' }))!.detail).toBeNull();
    expect(taskHeadStatus(t({ agent_state: 'running', status: 'running', agent_status: 'done', agent_status_reason: 'x' }))!.detail).toBeNull();
    expect(taskHeadStatus(t({ done_at: '2026-11-01T00:00:00Z', status: 'done', agent_status: 'done', agent_status_reason: 'x' }))!.detail).toBeNull();
  });
  it('drops a waiting or idle reason the PR has overtaken', () => {
    const reason = "CI checks Service and Web haven't started";
    expect(taskHeadStatus(t({ agent_status: 'waiting', status: 'waiting', agent_status_reason: reason }))!.detail).toBe(reason);
    expect(taskHeadStatus(t({ agent_status: 'waiting', status: 'queued', agent_status_reason: reason }))!.detail).toBeNull();
    expect(taskHeadStatus(t({ agent_status: 'waiting', status: 'in_review', agent_status_reason: reason }))!.detail).toBeNull();
    expect(taskHeadStatus(t({ agent_status: 'idle', status: 'queued', agent_status_reason: 'nothing pending' }))!.detail).toBeNull();
    expect(taskHeadStatus(t({ agent_status: 'idle', status: 'idle', agent_status_reason: 'nothing pending' }))!.detail).toBe('nothing pending');
  });
  it('uses the needs-you accent for a quiet dot when it is your turn', () => {
    expect(taskHeadStatus(t({ turn: 'me' }))!.dot).toBe('mine');
    expect(taskHeadStatus(t({ turn: 'agent' }))!.dot).toBe('dim');
  });
  it('keeps louder tones and never accents a finished task', () => {
    expect(taskHeadStatus(t({ turn: 'me', status: 'blocked', agent_status: 'blocked' }))!.dot).toBe('err');
    expect(taskHeadStatus(t({ turn: 'me', status: 'needs_approval', pending_permissions: 1 }))!.dot).toBe('warn');
    expect(taskHeadStatus(t({ turn: 'me', status: 'done', done_at: '2026-11-01T00:00:00Z' }))!.dot).toBe('dim');
  });
});

describe('prStatLine', () => {
  it('formats and pluralises', () => {
    expect(prStatLine({ additions: 30, deletions: 5, changed_files: 4 })).toBe('+30 −5 in 4 files');
    expect(prStatLine({ additions: 1, deletions: 0, changed_files: 1 })).toBe('+1 −0 in 1 file');
    expect(prStatLine({ additions: 0, deletions: 0, changed_files: 0 })).toBeNull();
    expect(prStatLine(null)).toBeNull();
  });
});

describe('workSessionOf', () => {
  it('picks the first work session, ignoring review ones', () => {
    expect(workSessionOf([t({ id: 'r', kind: 'review' }), t({ id: 'w' })])?.id).toBe('w');
    expect(workSessionOf([t({ id: 'r', kind: 'review' })])).toBeNull();
  });
});
