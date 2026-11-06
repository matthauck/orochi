import { describe, expect, it } from 'vitest';
import { buildSections } from './lists';
import type { TaskView } from './types';

const task = (id: string, done: boolean) =>
  ({ id, title: id, repo_id: 'R', turn: 'nobody', updated_at: id, done_at: done ? 'x' : null }) as unknown as TaskView;
const tasks = { a: task('a', false), b: task('b', true) };

describe('buildSections legacy showDone flag', () => {
  it('hides done tasks by default', () => {
    const s = buildSections('tasks', tasks, [], []);
    expect(s[0].items.map((i) => i.taskId)).toEqual(['a']);
  });
  it('lists done tasks when showDone is set', () => {
    const s = buildSections('tasks', tasks, [], [], '', true);
    expect(s[0].items.map((i) => i.taskId).sort()).toEqual(['a', 'b']);
  });
});

describe('buildSections archived', () => {
  const arch = { ...task('c', true), archived_at: 'y' } as TaskView;
  const all = { ...tasks, c: arch };
  it('hides archived tasks even when done tasks are shown', () => {
    const s = buildSections('tasks', all, [], [], '', true);
    expect(s[0].items.map((i) => i.taskId).sort()).toEqual(['a', 'b']);
    expect(buildSections('board', all, [], [], '', true).flatMap((x) => x.items).map((i) => i.taskId)).not.toContain('c');
    expect(buildSections('tree', all, [], [{ id: 'R', name: 'r' } as never], '', true).flatMap((x) => x.items).map((i) => i.taskId)).not.toContain('c');
  });
  it('lists archived tasks when showArchived is set', () => {
    const s = buildSections('tasks', all, [], [], '', false, { showArchived: true });
    expect(s[0].items.map((i) => i.taskId).sort()).toEqual(['a', 'c']);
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

// ---------- M4: drafts ----------
import type { Draft } from './types';

const dr = (id: string, status: Draft['status'], created: string): Draft =>
  ({ id, kind: 'reply', status, created_at: created, updated_at: created, decided_at: status === 'pending' ? null : created, title: id, source: 'agent', pr: null, task_id: null }) as unknown as Draft;

describe('drafts in the inbox and the Drafts view', () => {
  it('inbox draft items land in drafts_to_approve and carry the draft', () => {
    const drafts = { D1: dr('D1', 'pending', '1') };
    const inbox = [
      item('draft:D1', { kind: 'draft', group: 'drafts_to_approve', draft_id: 'D1' }),
      item('p1', { kind: 'permission', group: 'agent_needs_me' }),
    ];
    const s = buildSections('inbox', {}, inbox, [], '', false, { drafts });
    expect(s.map((x) => x.id)).toEqual(['agent_needs_me', 'drafts_to_approve']);
    const row = s[1].items[0];
    expect(row.draftId).toBe('D1');
    expect(row.draft?.id).toBe('D1');
  });
  it('a draft item without the group field still maps via its kind', () => {
    expect(groupOf(item('d', { kind: 'draft' }))).toBe('drafts_to_approve');
  });
  it('drafts mode splits pending (oldest first) from decided (newest first)', () => {
    const drafts = {
      A: dr('A', 'pending', '2'), B: dr('B', 'pending', '1'),
      C: dr('C', 'approved', '5'), D: dr('D', 'discarded', '9'),
    };
    const s = buildSections('drafts', {}, [], [], '', false, { drafts });
    expect(s.map((x) => x.id)).toEqual(['pending', 'decided']);
    expect(s[0].items.map((i) => i.draftId)).toEqual(['B', 'A']);
    expect(s[1].items.map((i) => i.draftId)).toEqual(['D', 'C']);
  });
  it('the filter matches draft titles', () => {
    const drafts = { A: dr('alpha', 'pending', '1'), B: dr('beta', 'pending', '2') };
    const s = buildSections('drafts', {}, [], [], 'alp', false, { drafts });
    expect(s[0].items.map((i) => i.draft?.title)).toEqual(['alpha']);
  });
});

// ---------- inbox: filter language, PRs view, sort ----------
import { parseFilter, prTermMatches } from './lists';
import type { PrSignals } from './types';

const sig = (over: Partial<PrSignals> = {}): PrSignals => ({
  labels: [], mergeable: true, mergeable_state: 'clean', checks_total: 0, checks_passed: 0, checks_failed: 0, checks_pending: 0,
  failed_checks: [], approvals: [], changes_requested_by: [], open_threads: 0, comment_count: 0, new_comments: 0,
  additions: 0, deletions: 0, changed_files: 0, reasons: [], ...over,
});
const full = (n: number, over: Partial<PrView> = {}): PrView =>
  pr(n, { my_role: 'watching', draft: false, ci_state: 'success', review_state: 'none', review_requested: false, unseen: true, last_activity: `2026-01-0${n}T00:00:00Z`, ...over });

describe('filter language', () => {
  it('splits free text from key:value terms and ignores unknown keys', () => {
    const f = parseFilter('retry is:failing -author:bob label:Bug http://x foo:bar');
    expect(f.text).toBe('retry http://x foo:bar');
    expect(f.terms).toEqual([
      { key: 'is', value: 'failing', neg: false },
      { key: 'author', value: 'bob', neg: true },
      { key: 'label', value: 'bug', neg: false },
    ]);
  });
  it('matches PR facts', () => {
    const p = full(1, { ci_state: 'failure', author: 'Alice', signals: sig({ labels: ['bug'], new_comments: 2, reasons: ['conflicts'] }) });
    const t = (s: string) => parseFilter(s).terms.every((x) => prTermMatches(p, x));
    expect(t('is:failing author:ali label:bu is:new is:conflicts')).toBe(true);
    expect(t('-is:failing')).toBe(false);
    expect(t('is:passing')).toBe(false);
    expect(t('repo:o/r role:watching -is:draft')).toBe(true);
  });
  it('filters inbox rows by terms and text; task rows only survive negated terms', () => {
    const prm = { 'github/o/r#1': full(1, { ci_state: 'failure' }), 'github/o/r#2': full(2) };
    const inbox = [
      item('x1', { kind: 'pr_activity', group: 'my_prs', pr: ref(1) }),
      item('x2', { kind: 'pr_activity', group: 'my_prs', pr: ref(2) }),
      item('perm', { group: 'agent_needs_me', task_id: 't1' }),
    ];
    const rows = (q: string) =>
      buildSections('inbox', {}, inbox, [], q, false, { prs: prm }).flatMap((s) => s.items.map((i) => i.inbox?.id));
    expect(rows('is:failing')).toEqual(['x1']);
    expect(rows('-is:failing')).toEqual(['perm', 'x2']);
    expect(rows('pr2')).toEqual(['x2']);
  });
});

describe('PRs view and sort', () => {
  const prs: Record<string, PrView> = {
    'github/o/r#1': full(1, { my_role: 'author' }),
    'github/o/r#2': full(2, { my_role: 'reviewer', review_requested: true }),
    'github/o/r#3': full(3, { author_tags: ['mute'] }),
    'github/o/r#4': full(4, { snoozed: true, snoozed_until: '2999-01-01T00:00:00Z' }),
    'github/o/r#5': full(5),
    'github/o/r#6': full(6, { state: 'merged' }),
  };
  it('groups open PRs by role; muted and snoozed only behind the toggle', () => {
    const s = buildSections('prs', {}, [], [], '', false, { prs });
    expect(s.map((x) => [x.id, x.items.map((i) => i.pr?.number)])).toEqual([
      ['mine', [1]], ['reviewing', [2]], ['involved', [5]],
    ]);
    const all = buildSections('prs', {}, [], [], '', false, { prs, showSnoozed: true });
    expect(all.map((x) => [x.id, x.items.map((i) => i.pr?.number)])).toEqual([
      ['mine', [1]], ['reviewing', [2]], ['involved', [5]], ['snoozed', [4]], ['muted', [3]],
    ]);
  });
  it('sorts by activity', () => {
    const extra = { prs: { a: full(1, { my_role: 'author' }), b: full(5, { my_role: 'author' }), c: full(3, { my_role: 'author' }) } };
    const nums = (sort: 'newest' | 'oldest') =>
      buildSections('prs', {}, [], [], '', false, { ...extra, sort })[0].items.map((i) => i.pr?.number);
    expect(nums('newest')).toEqual([5, 3, 1]);
    expect(nums('oldest')).toEqual([1, 3, 5]);
  });
  it('re-sorts inbox PR rows but leaves the default order alone', () => {
    const inbox = [
      item('o', { kind: 'pr_activity', group: 'my_prs', since: '2026-01-01T00:00:00Z', pr: ref(1) }),
      item('n', { kind: 'pr_activity', group: 'my_prs', since: '2026-01-02T00:00:00Z', pr: ref(2) }),
    ];
    const prm = {
      'github/o/r#1': full(1, { last_activity: '2026-02-05T00:00:00Z' }),
      'github/o/r#2': full(2, { last_activity: '2026-02-01T00:00:00Z' }),
    };
    const order = (sort: 'default' | 'newest' | 'oldest') =>
      buildSections('inbox', {}, inbox, [], '', false, { prs: prm, sort })[0].items.map((i) => i.inbox?.id);
    expect(order('default')).toEqual(['o', 'n']);
    expect(order('newest')).toEqual(['o', 'n']);
    expect(order('oldest')).toEqual(['n', 'o']);
  });
});

// ---------- host: filter, draft term helpers ----------
import { activeHost, draftMode, hasTerm, prHost, remoteHost, setTerm } from './lists';

describe('host filter', () => {
  const pv = (url: string) => ({ html_url: url, forge: 'x' }) as PrView;
  it('parses host: and -host:', () => {
    const f = parseFilter('foo host:GHE.corp -host:github.com');
    expect(f.text).toBe('foo');
    expect(f.terms).toEqual([
      { key: 'host', value: 'ghe.corp', neg: false },
      { key: 'host', value: 'github.com', neg: true },
    ]);
  });
  it('matches the forge host case-insensitively as a substring', () => {
    const p = pv('https://GHE.Corp.Example/a/b/pull/1');
    expect(prHost(p)).toBe('ghe.corp.example');
    expect(prTermMatches(p, { key: 'host', value: 'ghe.corp', neg: false })).toBe(true);
    expect(prTermMatches(p, { key: 'host', value: 'github.com', neg: false })).toBe(false);
    expect(prTermMatches(p, { key: 'host', value: 'github.com', neg: true })).toBe(true);
  });
  it('extracts hosts from git remotes', () => {
    expect(remoteHost('git@github.com:a/b.git')).toBe('github.com');
    expect(remoteHost('https://ghe.corp.example/a/b.git')).toBe('ghe.corp.example');
    expect(remoteHost('ssh://git@ghe.corp:22/a/b')).toBe('ghe.corp:22');
    expect(remoteHost('')).toBe('');
  });
  it('filters tasks by their repo remote host', () => {
    const repos = [
      { id: 'A', name: 'a', remote_url: 'git@github.com:x/a.git' },
      { id: 'B', name: 'b', remote_url: 'git@ghe.corp.example:x/b.git' },
    ] as never[];
    const ts = { 1: { ...task('1', false), repo_id: 'A' }, 2: { ...task('2', false), repo_id: 'B' } } as Record<string, TaskView>;
    const ids = (q: string) => buildSections('tasks', ts, [], repos, q).flatMap((s) => s.items).map((i) => i.taskId);
    expect(ids('host:ghe')).toEqual(['2']);
    expect(ids('-host:ghe')).toEqual(['1']);
  });
});

describe('filter term helpers', () => {
  it('cycles is:draft show / hide / only', () => {
    expect(draftMode('foo')).toBe('show');
    expect(draftMode(setTerm('foo', 'is', 'draft', 'neg'))).toBe('hide');
    expect(setTerm('foo', 'is', 'draft', 'neg')).toBe('foo -is:draft');
    expect(setTerm('foo -is:draft', 'is', 'draft', 'pos')).toBe('foo is:draft');
    expect(setTerm('foo is:draft', 'is', 'draft', null)).toBe('foo');
    expect(hasTerm('a IS:Draft', 'is', 'draft')).toBe(true);
  });
  it('reads the active host', () => {
    expect(activeHost('x host:ghe.corp')).toBe('ghe.corp');
    expect(activeHost('x -host:ghe.corp')).toBeNull();
  });
});
