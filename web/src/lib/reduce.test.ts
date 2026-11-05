import { describe, expect, it } from 'vitest';
import { applyEvent, emptyState, upsertEntry } from './reduce';
import type { TaskView, TranscriptEntry, TurnRecord } from './types';

const task = (over: Partial<TaskView> = {}): TaskView => ({
  id: 'T1', title: 't', repo_id: 'R', slot_id: null, branch: null, kind: 'work', base_commit: null,
  pr_number: null, created_at: '', updated_at: '', done_at: null, seen_turn: null, turn: 'agent',
  agent_state: 'running', pending_permissions: 0, turn_count: 0, repo_name: 'r', slot_name: null,
  waiting_since: null, ...over,
});
const asst = (seq: number, text: string, partial = false): TranscriptEntry => ({
  seq, task_id: 'T1', session_id: 'S', ts: '', type: 'assistant_text', message_id: 'm', text, partial,
});

describe('applyEvent', () => {
  it('task_updated upserts and task_removed deletes', () => {
    const s = emptyState();
    applyEvent(s, { type: 'task_updated', task: task() });
    expect(s.tasks.T1.title).toBe('t');
    applyEvent(s, { type: 'task_updated', task: task({ title: 'new' }) });
    expect(s.tasks.T1.title).toBe('new');
    applyEvent(s, { type: 'task_removed', task_id: 'T1' });
    expect(s.tasks.T1).toBeUndefined();
  });

  it('session_state_changed updates state and turn', () => {
    const s = emptyState();
    applyEvent(s, { type: 'task_updated', task: task() });
    applyEvent(s, { type: 'session_state_changed', task_id: 'T1', session_id: 'S', state: 'waiting_permission', turn: 'me' });
    expect(s.tasks.T1.agent_state).toBe('waiting_permission');
    expect(s.tasks.T1.turn).toBe('me');
  });

  it('transcript_appended replaces by seq (streaming) and appends new seqs', () => {
    const s = emptyState();
    applyEvent(s, { type: 'transcript_appended', entry: asst(1, 'Hel', true) });
    applyEvent(s, { type: 'transcript_appended', entry: asst(1, 'Hello', true) });
    applyEvent(s, { type: 'transcript_appended', entry: asst(1, 'Hello!', false) });
    applyEvent(s, { type: 'transcript_appended', entry: asst(2, 'next') });
    expect(s.transcripts.T1).toHaveLength(2);
    expect((s.transcripts.T1[0] as { text: string }).text).toBe('Hello!');
  });

  it('upsertEntry keeps ascending order for out-of-order inserts', () => {
    const list: TranscriptEntry[] = [asst(1, 'a'), asst(3, 'c')];
    upsertEntry(list, asst(2, 'b'));
    upsertEntry(list, asst(0, 'z'));
    expect(list.map((e) => e.seq)).toEqual([0, 1, 2, 3]);
  });

  it('permission lifecycle updates the pending map, the prompt entry and requests an inbox refetch', () => {
    const s = emptyState();
    applyEvent(s, {
      type: 'transcript_appended',
      entry: { seq: 1, task_id: 'T1', session_id: 'S', ts: '', type: 'permission_prompt', permission_id: 'P', tool: 'Bash', input: {}, decision: null },
    });
    const fx = applyEvent(s, {
      type: 'permission_requested',
      permission: { id: 'P', task_id: 'T1', session_id: 'S', tool: 'Bash', input: {}, requested_at: '' },
    });
    expect(fx.refetchInbox).toBe(true);
    expect(s.permissions.P).toBeDefined();
    const fx2 = applyEvent(s, { type: 'permission_resolved', permission_id: 'P', task_id: 'T1', decision: 'allow' });
    expect(fx2.refetchInbox).toBe(true);
    expect(s.permissions.P).toBeUndefined();
    const e = s.transcripts.T1[0];
    expect(e.type === 'permission_prompt' && e.decision).toBe('allow');
  });

  it('turn_snapshotted records the turn, bumps turn_count and diffVersion', () => {
    const s = emptyState();
    applyEvent(s, { type: 'task_updated', task: task() });
    const rec = { n: 2, task_id: 'T1', files_touched: [] } as unknown as TurnRecord;
    applyEvent(s, { type: 'turn_snapshotted', task_id: 'T1', turn: { ...rec, n: 2 } });
    applyEvent(s, { type: 'turn_snapshotted', task_id: 'T1', turn: { ...rec, n: 1 } });
    expect(s.turns.T1.map((t) => t.n)).toEqual([1, 2]);
    expect(s.tasks.T1.turn_count).toBe(2);
    expect(s.diffVersion.T1).toBe(2);
  });

  it('diff_changed bumps the per-task version so live diffs refetch', () => {
    const s = emptyState();
    applyEvent(s, { type: 'diff_changed', task_id: 'T1' });
    applyEvent(s, { type: 'diff_changed', task_id: 'T1' });
    applyEvent(s, { type: 'diff_changed', task_id: 'T2' });
    expect(s.diffVersion).toEqual({ T1: 2, T2: 1 });
  });

  it('inbox_changed asks for a refetch; hello records the version', () => {
    const s = emptyState();
    expect(applyEvent(s, { type: 'inbox_changed' }).refetchInbox).toBe(true);
    applyEvent(s, { type: 'hello', version: '0.1.0' });
    expect(s.version).toBe('0.1.0');
  });

  it('repo_updated upserts by id', () => {
    const s = emptyState();
    const repo = { id: 'R', name: 'a' } as never;
    applyEvent(s, { type: 'repo_updated', repo });
    applyEvent(s, { type: 'repo_updated', repo: { id: 'R', name: 'b' } as never });
    expect(s.repos).toHaveLength(1);
    expect(s.repos[0].name).toBe('b');
  });
});

describe('comment events', () => {
  const c = (over: Record<string, unknown> = {}) =>
    ({ id: 'C1', task_id: 'T1', created_at: '1', status: 'pending', body: 'x', ...over }) as never;
  it('created / updated upsert by id, deleted removes', () => {
    const s = emptyState();
    applyEvent(s, { type: 'comment_created', comment: c() });
    applyEvent(s, { type: 'comment_created', comment: c({ id: 'C2', created_at: '2' }) });
    applyEvent(s, { type: 'comment_updated', comment: c({ body: 'y', outdated: true }) });
    expect(s.comments.T1.map((x) => x.id)).toEqual(['C1', 'C2']);
    expect(s.comments.T1[0].body).toBe('y');
    applyEvent(s, { type: 'comment_deleted', task_id: 'T1', comment_id: 'C1' });
    expect(s.comments.T1.map((x) => x.id)).toEqual(['C2']);
  });
  it('comments_sent upserts every returned comment; task_removed drops them', () => {
    const s = emptyState();
    applyEvent(s, { type: 'comment_created', comment: c() });
    applyEvent(s, { type: 'comments_sent', task_id: 'T1', comment_ids: ['C1'], comments: [c({ status: 'sent' })], message_text: 'm', queued: false });
    expect(s.comments.T1[0].status).toBe('sent');
    applyEvent(s, { type: 'task_removed', task_id: 'T1' });
    expect(s.comments.T1).toBeUndefined();
  });
});
