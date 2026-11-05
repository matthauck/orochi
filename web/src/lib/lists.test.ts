import { describe, expect, it } from 'vitest';
import { buildSections } from './lists';
import type { TaskView } from './types';

const task = (id: string, done: boolean) =>
  ({ id, title: id, repo_id: 'R', turn: 'nobody', updated_at: id, done_at: done ? 'x' : null }) as unknown as TaskView;
const tasks = { a: task('a', false), b: task('b', true) };

describe('buildSections showDone', () => {
  it('hides done tasks by default', () => {
    const s = buildSections('tasks', tasks, [], []);
    expect(s[0].items.map((i) => i.taskId)).toEqual(['a']);
  });
  it('lists done tasks when showDone is set', () => {
    const s = buildSections('tasks', tasks, [], [], '', true);
    expect(s[0].items.map((i) => i.taskId).sort()).toEqual(['a', 'b']);
  });
});

// ---------- M3: inbox groups ----------
import { authorRank, groupOf, prAsInboxItem } from './lists';
import type { InboxItem, PrView } from './types';

const item = (id: string, over: Partial<InboxItem> = {}): InboxItem => ({
  id, kind: 'permission', task_id: null, permission_id: null, title: id, since: '2026-01-01T00:00:00Z', snoozed_until: null,
  ...over,
});
const pr = (n: number, over: Partial<PrView> = {}): PrView =>
  ({
    forge: 'github', owner: 'o', repo: 'r', number: n, title: `pr${n}`, author: 'a', state: 'open', group: 'review_requests',
    author_tags: [], snoozed: false, snoozed_until: null, snooze_until_activity: false, last_activity: '2026-01-01T00:00:00Z',
    attention_since: null, ...over,
  }) as PrView;
const ref = (n: number) => ({ forge: 'github', owner: 'o', repo: 'r', number: n });
const ids = (s: ReturnType<typeof buildSections>, sec: string) => s.find((x) => x.id === sec)?.items.map((i) => i.inbox?.id);

describe('inbox grouping', () => {
  it('orders groups and omits empty ones', () => {
    const inbox = [
      item('w', { kind: 'watching', group: 'watching', pr: ref(1) }),
      item('a', { group: 'agent_needs_me' }),
      item('m', { kind: 'pr_activity', group: 'my_prs', pr: ref(2) }),
      item('r', { kind: 'review_request', group: 'review_requests', pr: ref(3) }),
    ];
    const s = buildSections('inbox', {}, inbox, []);
    expect(s.map((x) => x.id)).toEqual(['agent_needs_me', 'my_prs', 'review_requests', 'watching']);
    expect(s.map((x) => x.label)).toEqual(['Agent needs me', 'My PRs', 'Review requests', 'Watching']);
  });

  it('falls back to kind when group is missing (old payloads)', () => {
    expect(groupOf(item('x', { kind: 'turn_finished' }))).toBe('agent_needs_me');
    expect(groupOf(item('x', { kind: 'pr_activity' }))).toBe('my_prs');
    expect(groupOf(item('x', { kind: 'draft' }))).toBe('drafts_to_approve');
  });

  it('my_prs and agent_needs_me: oldest first', () => {
    const inbox = [
      item('new', { kind: 'pr_activity', group: 'my_prs', since: '2026-01-02T00:00:00Z', pr: ref(1) }),
      item('old', { kind: 'pr_activity', group: 'my_prs', since: '2026-01-01T00:00:00Z', pr: ref(2) }),
    ];
    expect(ids(buildSections('inbox', {}, inbox, []), 'my_prs')).toEqual(['old', 'new']);
  });

  it('review_requests: priority author, then watch, then others; age within a rank', () => {
    const rr = (id: string, tags: InboxItem['author_tags'], since: string) =>
      item(id, { kind: 'review_request', group: 'review_requests', author_tags: tags, since, pr: ref(1) });
    const inbox = [
      rr('plain-old', [], '2026-01-01T00:00:00Z'),
      rr('watch', ['watch'], '2026-01-03T00:00:00Z'),
      rr('prio-new', ['priority'], '2026-01-05T00:00:00Z'),
      rr('prio-old', ['priority', 'watch'], '2026-01-04T00:00:00Z'),
      rr('plain-new', [], '2026-01-02T00:00:00Z'),
    ];
    expect(ids(buildSections('inbox', {}, inbox, []), 'review_requests')).toEqual([
      'prio-old', 'prio-new', 'watch', 'plain-old', 'plain-new',
    ]);
    expect([authorRank(['priority']), authorRank(['watch']), authorRank([])]).toEqual([0, 1, 2]);
  });

  it('hides snoozed unless showSnoozed; snoozed section lists snoozed tasks and PRs', () => {
    const future = new Date(Date.now() + 3600_000).toISOString();
    const t = { ...task('t1', false), snoozed_until: future, snooze_until_activity: false } as TaskView;
    const sp = pr(9, { snoozed: true, snoozed_until: future });
    const prs = { 'github/o/r#9': sp, 'github/o/r#8': pr(8) };
    const hidden = buildSections('inbox', { t1: t }, [], [], '', false, { prs });
    expect(hidden.find((x) => x.id === 'snoozed')).toBeUndefined();
    const shown = buildSections('inbox', { t1: t }, [], [], '', false, { prs, showSnoozed: true });
    const sn = shown.find((x) => x.id === 'snoozed')!;
    expect(sn.items.map((i) => i.taskId ?? i.pr?.number)).toEqual(['t1', 9]);
  });

  it('ignoring mode lists the report in the given order', () => {
    const e = (n: number) => ({ pr: pr(n), requested_since: `2026-01-0${n}T00:00:00Z`, age_secs: 1 });
    const s = buildSections('ignoring', {}, [], [], '', false, { ignoring: [e(1), e(2)] });
    expect(s[0].items.map((i) => i.pr?.number)).toEqual([1, 2]);
    expect(prAsInboxItem(pr(1), 'x').kind).toBe('review_request');
  });

  it('filter matches PR title, author and ref', () => {
    const inbox = [
      item('a', { kind: 'review_request', group: 'review_requests', title: 'Fix uploader', author: 'alice', pr: ref(5) }),
      item('b', { kind: 'review_request', group: 'review_requests', title: 'Other', author: 'bob', pr: ref(6) }),
    ];
    expect(ids(buildSections('inbox', {}, inbox, [], 'alice'), 'review_requests')).toEqual(['a']);
    expect(ids(buildSections('inbox', {}, inbox, [], 'r#6'), 'review_requests')).toEqual(['b']);
  });
});
