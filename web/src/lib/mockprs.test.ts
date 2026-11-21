import { describe, expect, it } from 'vitest';
import { createMockPrs } from './mockprs';
import { computeSignals } from './prsignals';
import type { PrDetail, PrView, Repo, TaskView } from './types';

function mockApi() {
  const events: unknown[] = [];
  const api = createMockPrs({
    emit: (e) => events.push(e),
    repos: [{ id: 'R1', full_name: 'acme/webapp' } as Repo],
    tasks: {} as Record<string, TaskView>,
    startTask: () => ({}) as TaskView,
  });
  return { api, events };
}
const ref = (n: number, owner = 'acme', repo = 'webapp') => ({ forge: 'github', owner, repo, number: n });

describe('review-requested PRs in the inbox', () => {
  const linked = { T9: { id: 'T9', repo_id: 'R1', pr_number: 501, done_at: null, kind: 'review' } } as unknown as Record<string, TaskView>;
  const withTask = () => {
    const events: unknown[] = [];
    const api = createMockPrs({ emit: (e) => events.push(e), repos: [{ id: 'R1', full_name: 'acme/webapp' } as Repo], tasks: linked, startTask: () => ({}) as TaskView });
    return api;
  };
  it('one row carries task_id when a task is linked, none otherwise', () => {
    const items = withTask().inboxItems();
    expect(items.find((i) => i.pr?.number === 501)?.task_id).toBe('T9');
    expect(items.find((i) => i.pr?.number === 497)?.task_id).toBeNull();
  });
  it('stay in the inbox after the PR is opened (marked seen)', async () => {
    const api = withTask();
    const has = () => api.inboxItems().some((i) => i.pr?.number === 501 && i.group === 'review_requests');
    expect(has()).toBe(true);
    await api.prSeen!(ref(501));
    expect(has()).toBe(true);
  });
});

describe('mock PR data exercises every inbox state', () => {
  it('has CI failing, approved/ready, changes requested, draft, snoozed, muted, merged and closed PRs', async () => {
    const { api } = mockApi();
    const all = await api.listPrs!({ state: 'all' });
    const by = (f: (p: PrView) => boolean) => all.filter(f).map((p) => p.number);
    expect(by((p) => p.ci_state === 'failure' && p.my_role === 'author')).toContain(77);
    expect(by((p) => p.signals?.reasons.includes('changes_requested') ?? false)).toContain(482);
    expect(by((p) => p.signals?.reasons.includes('ready_to_merge') ?? false).sort()).toEqual([497, 512]);
    expect(by((p) => p.signals?.reasons.includes('conflicts') ?? false)).toEqual(expect.arrayContaining([77, 520]));
    expect(by((p) => p.draft)).toEqual(expect.arrayContaining([430, 510]));
    expect(by((p) => p.snoozed)).toEqual([90]);
    expect(by((p) => p.author_tags.includes('mute'))).toEqual([12]);
    expect(by((p) => p.state === 'merged')).toEqual([455]);
    expect(by((p) => p.state === 'closed')).toEqual([301]);
    expect(by((p) => (p.signals?.comment_count ?? 0) >= 30)).toEqual([501]);
  });

  it('serves detail with a checks list, labels and a big diff', async () => {
    const { api } = mockApi();
    const d = await api.getPr!(ref(77, 'mhauck', 'orochi'));
    expect(d.detail.checks.items?.[0]).toMatchObject({ status: 'failed', url: expect.stringContaining('https://') });
    expect(d.detail.checks.failed_names.length).toBe(3);
    const big = await api.prDiff!(ref(501));
    expect(big.files.length).toBeGreaterThan(40);
    expect(big.files[0].hunks.length).toBeGreaterThan(10);
    expect(big.files.some((f) => f.status === 'added') && big.files.some((f) => f.status === 'deleted')).toBe(true);
    const docs = await api.prDiff!(ref(482));
    // The two review threads point at lines present in the diff.
    const lines = docs.files.find((f) => f.path === 'docs/api.md')!.hunks.flatMap((h) => h.lines.map((l) => l.new));
    expect(lines).toContain(214);
    expect(lines).toContain(230);
    const rename = await api.prDiff!(ref(497));
    expect(rename.files.some((f) => f.status === 'renamed' && f.old_path)).toBe(true);
    expect(rename.files.some((f) => f.binary)).toBe(true);
  });

  it('seen / unseen / refresh round-trip through the mock', async () => {
    const { api, events } = mockApi();
    const before = (await api.listPrs!({})).find((p) => p.number === 482)!;
    expect(before.signals!.new_comments).toBeGreaterThan(0);
    const seen = await api.prSeen!(ref(482));
    expect(seen.signals!.new_comments).toBe(0);
    expect(seen.unseen).toBe(false);
    const un = await api.prUnseen!(ref(482));
    expect(un.last_seen).toBeNull();
    expect(un.signals!.new_comments).toBeGreaterThan(0);
    const d = await api.prRefresh!(ref(482));
    expect(d.detail.title).toContain('API examples');
    expect(events.length).toBeGreaterThan(2);
  });
});

describe('computeSignals', () => {
  const detail = (over: Partial<PrDetail> = {}): PrDetail =>
    ({ reviews: [], threads: [], comments: [], checks: { total: 0, passed: 0, failed: 0, pending: 0, failed_names: [], conclusion: 'none' }, mergeable: true, mergeable_state: 'clean', ...over }) as unknown as PrDetail;
  const core = { review_state: 'none', ci_state: 'none', review_requested: false, draft: false, last_seen: null } as const;

  it('mirrors the daemon: priority order and ready_to_merge', () => {
    expect(computeSignals({ ...core, review_state: 'approved', ci_state: 'success' }, detail(), 'me').reasons).toEqual(['ready_to_merge']);
    expect(computeSignals({ ...core, review_state: 'approved', ci_state: 'success' }, detail({ mergeable_state: 'blocked' }), 'me').reasons).toEqual(['approved']);
    // Mergeability not computed yet: approved, not ready.
    expect(computeSignals({ ...core, review_state: 'approved', ci_state: 'success' }, detail({ mergeable: null, mergeable_state: 'unknown' }), 'me').reasons).toEqual(['approved']);
    expect(
      computeSignals({ ...core, review_state: 'changes_requested', ci_state: 'failure', review_requested: true }, detail({ mergeable: false, mergeable_state: 'dirty' }), 'me').reasons,
    ).toEqual(['changes_requested', 'ci_failed', 'review_requested', 'conflicts']);
  });

  it('counts new comments by others since last_seen, never my own', () => {
    const d = detail({
      comments: [
        { id: 1, author: 'bob', body: 'x', created_at: '2026-01-01T10:00:00Z' },
        { id: 2, author: 'bob', body: 'x', created_at: '2026-01-01T12:00:00Z' },
        { id: 3, author: 'Me', body: 'x', created_at: '2026-01-01T12:30:00Z' },
      ],
    });
    expect(computeSignals({ ...core, last_seen: '2026-01-01T11:00:00Z' }, d, 'me').new_comments).toBe(1);
    expect(computeSignals(core, d, 'me').new_comments).toBe(2);
  });
});
