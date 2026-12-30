import { describe, expect, it } from 'vitest';
import { addEntryIfAbsent, applyEvent, dropTaskData, emptyState as blank, mergeFetched, prKey, upsertEntry, upsertReplyEntry } from './reduce';
import type { TaskView, TranscriptEntry, TurnRecord } from './types';

/** T1 is held (opened), so events about its conversation are kept. */
const emptyState = () => {
  const s = blank();
  s.transcripts.T1 = [];
  return s;
};

const task = (over: Partial<TaskView> = {}): TaskView => ({
  id: 'T1', title: 't', repo_id: 'R', slot_id: null, branch: null, kind: 'work', base_commit: null,
  pr_number: null, created_at: '', updated_at: '', done_at: null, seen_turn: null, turn: 'agent',
  agent_state: 'running', status: 'running', pending_permissions: 0, turn_count: 0, repo_name: 'r', slot_name: null,
  waiting_since: null, snoozed_until: null, snooze_until_activity: false, ...over,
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

  it('plan_limits sets the limits (keeping cost totals) and asks for a usage refetch', () => {
    const s = emptyState();
    const limits = { five_hour: { utilization: 0.2, resets_at: '', status: 'allowed' }, seven_day: null, using_overage: false, updated_at: '' };
    expect(applyEvent(s, { type: 'plan_limits', limits })).toEqual({ refetchUsage: true });
    expect(s.usage?.limits).toEqual(limits);
    s.usage!.total.cost_usd = 3;
    applyEvent(s, { type: 'plan_limits', limits: { ...limits, using_overage: true } });
    expect(s.usage?.total.cost_usd).toBe(3);
    expect(s.usage?.limits?.using_overage).toBe(true);
  });

  it('plan_limits of another vendor is kept apart from claude\'s', () => {
    const s = emptyState();
    const l = { five_hour: { utilization: 0.2, resets_at: '', status: 'allowed' }, seven_day: null, using_overage: false, updated_at: '' };
    const cx = { five_hour: null, seven_day: null, windows: [{ utilization: 0.5, resets_at: '', status: 'allowed', duration_mins: 43200 }], using_overage: false, updated_at: '' };
    applyEvent(s, { type: 'plan_limits', limits: l, vendor: 'anthropic' });
    applyEvent(s, { type: 'plan_limits', limits: cx, vendor: 'open_ai' });
    expect(s.usage?.limits).toEqual(l);
    expect(s.usage?.vendor_limits?.open_ai).toEqual(cx);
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

  it('addEntryIfAbsent: a late send response never undoes a newer event (queued -> delivered)', () => {
    const user = (queued: boolean): TranscriptEntry => ({ seq: 2, task_id: 'T1', session_id: null, ts: '', type: 'user_message', text: 'hi', queued });
    const list: TranscriptEntry[] = [asst(1, 'a')];
    addEntryIfAbsent(list, user(true)); // response first: shown as queued
    expect(list.map((e) => e.seq)).toEqual([1, 2]);
    upsertEntry(list, user(false)); // delivered
    addEntryIfAbsent(list, user(true)); // stale response
    expect(list).toHaveLength(2);
    expect((list[1] as { queued: boolean }).queued).toBe(false);
  });

  it('mergeFetched: a fetch response never undoes text a live event streamed meanwhile', () => {
    const list: TranscriptEntry[] = [asst(1, 'a'), asst(2, 'the full reply')]; // seq 2 came live during the fetch
    mergeFetched(list, [asst(1, 'a'), asst(2, 'the fu'), asst(3, 'c')], new Set([2]));
    expect(list.map((e) => (e as { text: string }).text)).toEqual(['a', 'the full reply', 'c']);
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

  it('background clone: progress, then ready / failed effects, then removal', () => {
    const s = emptyState();
    const at = '2026-11-09T00:00:00Z';
    const cloning = { id: 'R', name: 'a', clone: { state: 'cloning', started_at: at } } as never;
    expect(applyEvent(s, { type: 'repo_updated', repo: cloning })).toEqual({});
    applyEvent(s, { type: 'repo_clone_progress', repo_id: 'R', clone: { state: 'cloning', phase: 'clone', percent: 40, started_at: at } });
    expect(s.repos[0].clone?.percent).toBe(40);
    const fx = applyEvent(s, { type: 'repo_updated', repo: { id: 'R', name: 'a' } as never });
    expect(fx.repoReady?.id).toBe('R');
    // Already ready: no second effect.
    expect(applyEvent(s, { type: 'repo_updated', repo: { id: 'R', name: 'a' } as never }).repoReady).toBeUndefined();

    applyEvent(s, { type: 'repo_updated', repo: { id: 'F', name: 'f', clone: { state: 'cloning', started_at: at } } as never });
    const failed = applyEvent(s, { type: 'repo_updated', repo: { id: 'F', name: 'f', clone: { state: 'failed', error: 'boom', started_at: at } } as never });
    expect(failed.repoFailed?.clone?.error).toBe('boom');
    applyEvent(s, { type: 'repo_removed', repo_id: 'F' });
    expect(s.repos.map((r) => r.id)).toEqual(['R']);
  });
});

describe('tasks that are not held', () => {
  const evs = (id: string) => [
    { type: 'transcript_appended', entry: { ...asst(1, 'a'), task_id: id } },
    { type: 'turn_snapshotted', task_id: id, turn: { n: 1 } },
    { type: 'background_output', task_id: id, id: 'j', offset: 0, data: 'x', output_bytes: 1 },
    { type: 'comment_created', comment: { id: 'C', task_id: id, created_at: '1' } },
    { type: 'comments_sent', task_id: id, comment_ids: ['C'], comments: [{ id: 'C', task_id: id, created_at: '1' }], message_text: '', queued: false },
  ] as never[];
  const kept = (s: ReturnType<typeof blank>) => [s.transcripts, s.turns, s.comments, s.bgOutput].map((m) => Object.keys(m).length);
  it('keep nothing of their conversation, but still count turns and diffs', () => {
    const s = blank();
    applyEvent(s, { type: 'task_updated', task: task() });
    for (const e of evs('T1')) applyEvent(s, e);
    expect(kept(s)).toEqual([0, 0, 0, 0]);
    expect(s.tasks.T1.turn_count).toBe(1);
    expect(s.diffVersion.T1).toBe(1);
  });
  it('dropTaskData frees one task and leaves the others', () => {
    const s = blank();
    s.transcripts = { T1: [], T2: [] };
    for (const e of [...evs('T1'), ...evs('T2')]) applyEvent(s, e);
    expect(kept(s)).toEqual([2, 2, 2, 2]);
    dropTaskData(s, 'T1');
    expect(kept(s)).toEqual([1, 1, 1, 1]);
    expect(s.transcripts.T2).toHaveLength(1);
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
  it('a late pending event does not unsend a sent comment', () => {
    const s = emptyState();
    s.comments.T1 = [c({ status: 'sent' })];
    applyEvent(s, { type: 'comment_created', comment: c() });
    expect(s.comments.T1[0].status).toBe('sent');
    applyEvent(s, { type: 'comment_updated', comment: c({ status: 'sent', outdated: true }) });
    expect(s.comments.T1[0].outdated).toBe(true);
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

describe('M3 events', () => {
  const pr = (over: Record<string, unknown> = {}) =>
    ({ forge: 'github', owner: 'Acme', repo: 'Widgets', number: 42, title: 't', ...over }) as never;
  const status = (over: Record<string, unknown> = {}) => ({ id: 'github', pr_count: 1, poll_errors: [], ...over }) as never;

  it('prKey is case-insensitive on owner/repo', () => {
    expect(prKey({ forge: 'github', owner: 'ACME', repo: 'widgets', number: 1 })).toBe(prKey({ forge: 'github', owner: 'acme', repo: 'Widgets', number: 1 }));
  });

  it('pr_updated upserts by (forge, owner, repo, number)', () => {
    const s = emptyState();
    applyEvent(s, { type: 'pr_updated', pr: pr() });
    applyEvent(s, { type: 'pr_updated', pr: pr({ owner: 'acme', repo: 'widgets', title: 'new' }) });
    applyEvent(s, { type: 'pr_updated', pr: pr({ number: 43 }) });
    expect(Object.keys(s.prs)).toHaveLength(2);
    expect(s.prs['github/acme/widgets#42'].title).toBe('new');
  });

  it('pr_updated refreshes the view fields of a loaded detail', () => {
    const s = emptyState();
    s.prDetail['github/acme/widgets#42'] = { ...(pr() as object), detail: { checks: 1 }, events: [], unseen: true } as never;
    applyEvent(s, { type: 'pr_updated', pr: pr({ unseen: false }) });
    const d = s.prDetail['github/acme/widgets#42'] as unknown as { unseen: boolean; detail: unknown };
    expect(d.unseen).toBe(false);
    expect(d.detail).toEqual({ checks: 1 });
  });

  it('forge_status upserts by id', () => {
    const s = emptyState();
    applyEvent(s, { type: 'forge_status', status: status() });
    applyEvent(s, { type: 'forge_status', status: status({ pr_count: 5 }) });
    applyEvent(s, { type: 'forge_status', status: status({ id: 'ghe' }) });
    expect(s.forge).toHaveLength(2);
    expect(s.forge[0].pr_count).toBe(5);
  });

  it('forge_removed drops the forge and its PRs', () => {
    const s = emptyState();
    applyEvent(s, { type: 'forge_status', status: status() });
    applyEvent(s, { type: 'forge_status', status: status({ id: 'ghe' }) });
    applyEvent(s, { type: 'pr_updated', pr: pr() });
    applyEvent(s, { type: 'pr_updated', pr: pr({ forge: 'ghe' }) });
    s.prDetail['ghe/acme/widgets#42'] = { ...(pr({ forge: 'ghe' }) as object) } as never;
    expect(applyEvent(s, { type: 'forge_removed', forge: 'ghe' }).refetchInbox).toBe(true);
    expect(s.forge).toHaveLength(1);
    expect(s.forge[0].id).not.toBe('ghe');
    expect(Object.keys(s.prs)).toEqual(['github/acme/widgets#42']);
    expect(s.prDetail).toEqual({});
  });

  it('inbox_changed asks for an inbox refetch; pr_updated does not', () => {
    const s = emptyState();
    expect(applyEvent(s, { type: 'inbox_changed' }).refetchInbox).toBe(true);
    expect(applyEvent(s, { type: 'pr_updated', pr: pr() }).refetchInbox).toBeUndefined();
  });
});

// ---------- M4: rules ----------
import type { RuleFiring } from './types';

const firing = (id: number): RuleFiring => ({
  id, rule: 'r', event: 'ReviewRequested', pr: null, head_sha: null, outcome: 'fired', action: 'notify', task_id: null, detail: '', at: '',
});

describe('applyEvent rules', () => {
  it('rule_fired prepends, dedupes by id, caps the list and asks for a rules refetch', () => {
    const s = emptyState();
    expect(applyEvent(s, { type: 'rule_fired', firing: firing(1) })).toEqual({ refetchRules: true });
    applyEvent(s, { type: 'rule_fired', firing: firing(2) });
    applyEvent(s, { type: 'rule_fired', firing: { ...firing(1), outcome: 'failed' } });
    expect(s.firings.map((f) => f.id)).toEqual([1, 2]);
    expect(s.firings[0].outcome).toBe('failed');
    for (let i = 10; i < 200; i++) applyEvent(s, { type: 'rule_fired', firing: firing(i) });
    expect(s.firings).toHaveLength(100);
  });
});

describe('upsertReplyEntry', () => {
  const msg = (queued: boolean, text = 'later'): TranscriptEntry => ({
    seq: 5, task_id: 'T1', session_id: 'S', ts: '', type: 'user_message', text, queued,
  } as TranscriptEntry);
  it('keeps a delivered message delivered when a late reply still says queued', () => {
    const list = [msg(false)];
    upsertReplyEntry(list, msg(true));
    expect(list).toEqual([msg(false)]);
  });
  it('applies other replies like upsertEntry', () => {
    const list = [msg(true)];
    upsertReplyEntry(list, msg(false, 'sent'));
    expect(list).toEqual([msg(false, 'sent')]);
    const empty: TranscriptEntry[] = [];
    upsertReplyEntry(empty, msg(true));
    expect(empty).toEqual([msg(true)]);
  });
});
