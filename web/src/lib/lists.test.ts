import { describe, expect, it } from 'vitest';
import { applyCollapsed, buildSections, collapseSubtasks, flatItems, parseCollapsed, sectionOfKey, teamSections, toggleCollapsed } from './lists';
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

describe('task groups', () => {
  const kid = (id: string, parent: string | null, updated: string) =>
    ({ ...task(id, false), parent_id: parent, updated_at: updated, created_at: updated }) as TaskView;
  const rows = (s: ReturnType<typeof buildSections>) => flatItems(s).map((i) => `${i.taskId}:${i.depth ?? 0}`);
  it('lists children right under their parent, at any depth', () => {
    const ts = {
      p: kid('p', null, '1'),
      c1: kid('c1', 'p', '5'),
      c2: kid('c2', 'p', '3'),
      g: kid('g', 'c2', '9'),
      x: kid('x', null, '4'),
    };
    expect(rows(buildSections('tasks', ts, [], []))).toEqual(['x:0', 'p:0', 'c1:1', 'c2:1', 'g:2']);
  });
  it('keeps a child whose parent is not listed (archived) at the top', () => {
    const ts = { c: kid('c', 'gone', '2'), x: kid('x', null, '1') };
    expect(rows(buildSections('tasks', ts, [], []))).toEqual(['c:0', 'x:0']);
  });
  it('a filter that hides the parent leaves the matching child at the top', () => {
    const ts = { p: kid('p', null, '1'), cat: kid('cat', 'p', '2') };
    expect(rows(buildSections('tasks', ts, [], [], 'cat'))).toEqual(['cat:0']);
  });
  it('counts nested rows and folds them under a collapsed task', () => {
    const ts = {
      p: kid('p', null, '1'),
      c1: kid('c1', 'p', '5'),
      c2: kid('c2', 'p', '3'),
      g: kid('g', 'c2', '9'),
      x: kid('x', null, '4'),
    };
    const s = buildSections('tasks', ts, [], []);
    expect(flatItems(s).map((i) => `${i.taskId}:${i.kids ?? 0}`)).toEqual(['x:0', 'p:3', 'c1:0', 'c2:1', 'g:0']);
    expect(rows(collapseSubtasks(s, ['p']))).toEqual(['x:0', 'p:0']);
    expect(rows(collapseSubtasks(s, ['c2']))).toEqual(['x:0', 'p:0', 'c1:1', 'c2:1']);
    // A task without subtasks hides nothing.
    expect(rows(collapseSubtasks(s, ['x', 'c1']))).toEqual(rows(s));
  });
  it('orders by creation by default, by activity on request', () => {
    const ts = {
      old: { ...kid('old', null, '1'), updated_at: '9' } as TaskView,
      new: { ...kid('new', null, '5'), updated_at: '5' } as TaskView,
    };
    expect(rows(buildSections('tasks', ts, [], []))).toEqual(['new:0', 'old:0']);
    expect(rows(buildSections('tasks', ts, [], [], '', false, { taskSort: 'activity' }))).toEqual(['old:0', 'new:0']);
  });
  it('lists each task of a cycle once', () => {
    const ts = { a: kid('a', 'b', '1'), b: kid('b', 'a', '2') };
    expect(flatItems(buildSections('tasks', ts, [], [])).map((i) => i.taskId).sort()).toEqual(['a', 'b']);
  });
});

describe('collapsed sections', () => {
  const row = (key: string) => ({ key }) as never;
  const secs = [
    { id: 'my_prs', label: 'Mine', items: [row('a'), row('b')] },
    { id: 'watching', label: 'Watching', items: [row('c')] },
    { id: 'all', label: 'All', items: [row('d')] },
  ];
  it('empties collapsed sections but keeps their headers', () => {
    const v = applyCollapsed(secs, ['my_prs']);
    expect(v.map((s) => s.id)).toEqual(['my_prs', 'watching', 'all']);
    expect(flatItems(v).map((i) => i.key)).toEqual(['c', 'd']);
  });
  it('never collapses the synthetic all section and is a no-op when empty', () => {
    expect(flatItems(applyCollapsed(secs, ['all'])).length).toBe(4);
    expect(applyCollapsed(secs, [])).toBe(secs);
  });
  it('toggles ids immutably', () => {
    expect(toggleCollapsed(['x'], 'y')).toEqual(['x', 'y']);
    expect(toggleCollapsed(['x', 'y'], 'x')).toEqual(['y']);
  });
  it('finds the section of a row key', () => {
    expect(sectionOfKey(secs, 'c')).toBe('watching');
    expect(sectionOfKey(secs, 'zz')).toBeNull();
    expect(sectionOfKey(secs, null)).toBeNull();
  });
});

describe('buildSections archived', () => {
  const arch = { ...task('c', true), archived_at: 'y' } as TaskView;
  const all = { ...tasks, c: arch };
  it('hides archived tasks even when done tasks are shown', () => {
    const s = buildSections('tasks', all, [], [], '', true);
    expect(s[0].items.map((i) => i.taskId).sort()).toEqual(['a', 'b']);
    const grouped = buildSections('tasks', all, [], [{ id: 'R', name: 'r' } as never], '', true, { groupByRepo: true });
    expect(grouped.flatMap((x) => x.items).map((i) => i.taskId)).not.toContain('c');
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
  it('is:merged / is:closed list PRs that are no longer open; is:open keeps them out', () => {
    const more = { ...prs, 'github/o/r#7': full(7, { state: 'closed', my_role: 'author' }) };
    const nums = (f: string) => buildSections('prs', {}, [], [], f, false, { prs: more }).flatMap((x) => x.items.map((i) => i.pr?.number));
    expect(nums('is:merged')).toEqual([6]);
    expect(nums('is:closed')).toEqual([7]);
    expect(nums('is:open')).toEqual([1, 2, 5]);
    expect(nums('')).toEqual([1, 2, 5]);
  });
  it('watched PRs get their own section while the watch runs', () => {
    const w = {
      ...prs,
      'github/o/r#8': full(8, { watch_until: '2999-01-01T00:00:00Z', watch_reason: 'team_reviewed' }),
      'github/o/r#9': full(9, { watch_until: '2000-01-01T00:00:00Z', watch_reason: 'manual' }),
    };
    const s = buildSections('prs', {}, [], [], '', false, { prs: w });
    expect(s.map((x) => [x.id, x.items.map((i) => i.pr?.number)])).toEqual([
      ['mine', [1]], ['reviewing', [2]], ['watched', [8]], ['involved', [9, 5]],
    ]);
    const f = buildSections('prs', {}, [], [], 'is:watched', false, { prs: w });
    expect(f.flatMap((x) => x.items.map((i) => i.pr?.number))).toEqual([8]);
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

describe('team review request sections', () => {
  const item = (id: string, group: InboxItem['group'], extra: Partial<InboxItem> = {}): InboxItem => ({
    id, kind: 'review_request', task_id: null, permission_id: null, title: id, since: `2026-01-0${id.length}`, snoozed_until: null,
    group, pr: { forge: 'github', owner: 'o', repo: 'r', number: id.length }, author: 'x', author_tags: [], reason: null, ...extra,
  });
  const inbox = [
    item('o1', 'team_review_requests', { teams: ['core'] }),
    item('t11', 'team_review_requests', { from_teammate: true, teams: ['core'] }),
    item('t2', 'team_review_requests', { from_teammate: true, since: '2026-01-01' }),
    item('p', 'review_requests'),
  ];
  it('puts teammates first, then the rest, after review requests', () => {
    const s = buildSections('inbox', {}, inbox, []);
    expect(s.map((x) => x.id)).toEqual(['review_requests', 'teammates', 'others']);
    expect(s[1].label).toBe('From your teammates');
    expect(s[2].label).toBe('Team requests');
    // oldest first within a section
    expect(s[1].items.map((i) => i.inbox?.id)).toEqual(['t2', 't11']);
    expect(s[2].items.map((i) => i.inbox?.id)).toEqual(['o1']);
  });
  it('omits an empty section', () => {
    expect(teamSections([item('a', 'team_review_requests')]).map((x) => x.id)).toEqual(['others']);
  });
  it('collapsing hides the rows, so the cursor skips them', () => {
    const s = applyCollapsed(buildSections('inbox', {}, inbox, []), ['teammates']);
    expect(s.map((x) => x.id)).toEqual(['review_requests', 'teammates', 'others']);
    expect(flatItems(s).map((i) => i.inbox?.id)).toEqual(['p', 'o1']);
  });
  it('parses stored collapsed state defensively', () => {
    expect(parseCollapsed('["teammates"]')).toEqual(['teammates']);
    expect(parseCollapsed('{"a":1}')).toEqual([]);
    expect(parseCollapsed('nope')).toEqual([]);
    expect(parseCollapsed(null)).toEqual([]);
    expect(parseCollapsed('["a", 3]')).toEqual(['a']);
  });
});

describe('group by repo', () => {
  const repos = [{ id: 'A', name: 'a', full_name: 'o/zeta' }, { id: 'B', name: 'b', full_name: 'o/alpha' }] as never[];
  const t = (id: string, repo_id: string) => ({ ...task(id, false), repo_id }) as TaskView;
  it('tasks: one section per repo sorted by name, unknown repos last', () => {
    const ts = { 1: t('1', 'A'), 2: t('2', 'B'), 3: t('3', 'A'), 4: t('4', 'X') };
    const s = buildSections('tasks', ts, [], repos, '', false, { groupByRepo: true });
    expect(s.map((x) => [x.id, x.label, x.items.map((i) => i.taskId).sort()])).toEqual([
      ['repo:o/alpha', 'o/alpha', ['2']], ['repo:o/zeta', 'o/zeta', ['1', '3']], ['other', 'Other', ['4']],
    ]);
    expect(buildSections('tasks', ts, [], repos).map((x) => x.id)).toEqual(['tasks:mine']);
  });
  it('tasks: filter drops emptied sections', () => {
    const ts = { 1: t('1', 'A'), 2: t('2', 'B') };
    expect(buildSections('tasks', ts, [], repos, '2', false, { groupByRepo: true }).map((x) => x.id)).toEqual(['repo:o/alpha']);
  });
  it('prs: sections per owner/repo, collapsible like role sections', () => {
    const mk = (n: number, repo: string) => ({ ...full(n, { my_role: 'author' }), owner: 'o', repo }) as PrView;
    const prs = { a: mk(1, 'beta'), b: mk(2, 'alpha'), c: mk(3, 'beta') };
    const s = buildSections('prs', {}, [], [], '', false, { prs, groupByRepo: true });
    expect(s.map((x) => [x.id, x.items.map((i) => i.pr?.number).sort()])).toEqual([['repo:o/alpha', [2]], ['repo:o/beta', [1, 3]]]);
    expect(flatItems(applyCollapsed(s, ['repo:o/beta'])).map((i) => i.pr?.number)).toEqual([2]);
  });
});

// ---------- row titles, drafts in the inbox, task sections and terms ----------
import { rowTitle, stripPrRef, taskIsMine, wantsArchived, wantsDrafts } from './lists';

describe('stripPrRef / rowTitle', () => {
  it('drops a leading reference to the same PR', () => {
    expect(stripPrRef('acme/w#42: Fix it', 42)).toBe('Fix it');
    expect(stripPrRef('w#42: Fix it', 42)).toBe('Fix it');
    expect(stripPrRef('Review acme/w#42: Fix: it', 42)).toBe('Fix: it');
    expect(stripPrRef('PR acme/w#42: Fix it', 42)).toBe('Fix it');
    expect(stripPrRef('acme/w#43: Fix it', 42)).toBe('acme/w#43: Fix it');
    expect(stripPrRef('Fix it #42', 42)).toBe('Fix it #42');
    expect(stripPrRef('acme/w#42: Fix it', null)).toBe('acme/w#42: Fix it');
  });
  it('uses the task title, else the inbox title', () => {
    const t = { ...task('t', false), title: 'Review o/r#7: Add x', pr_number: 7 } as TaskView;
    expect(rowTitle({ task: t, inbox: null, pr: null })).toBe('Add x');
    expect(rowTitle({ task: null, inbox: item('i', { title: 'o/r#7: Add x' }), pr: ref(7) })).toBe('Add x');
  });
});

describe('drafts in the inbox', () => {
  const inbox = [
    item('a', { kind: 'review_request', group: 'review_requests', pr: ref(1), title: 'ready' }),
    item('b', { kind: 'review_request', group: 'review_requests', pr: ref(2), title: 'wip', draft: true }),
    item('c', { kind: 'permission', group: 'agent_needs_me', task_id: null }),
  ];
  const prs = { [`github/o/r#1`]: pr(1, { task_ids: [] }), [`github/o/r#2`]: pr(2, { draft: true, task_ids: [] }) };
  const all = (f: string) => flatItems(buildSections('inbox', {}, inbox, [], f, false, { prs })).map((i) => i.inbox?.id);
  it('hides drafts by default and with -is:draft', () => {
    expect(all('')).toEqual(['c', 'a']);
    expect(all('-is:draft')).toEqual(['c', 'a']);
  });
  it('is:draft brings drafts in (and keeps only them)', () => {
    expect(wantsDrafts('x is:draft')).toBe(true);
    expect(wantsDrafts('-is:draft')).toBe(false);
    expect(all('is:draft')).toEqual(['b']);
  });
  it('the PRs view shows drafts unless filtered out', () => {
    const v = (f: string) => flatItems(buildSections('prs', {}, [], [], f, false, { prs })).map((i) => i.pr?.number).sort();
    expect(v('')).toEqual([1, 2]);
    expect(v('-is:draft')).toEqual([1]);
    expect(v('is:draft')).toEqual([2]);
  });
});

describe('tasks: Mine / Others\' PRs and is: terms', () => {
  const mk = (id: string, over: Partial<TaskView> = {}) => ({ ...task(id, false), kind: 'work', ...over }) as TaskView;
  const ts = {
    own: mk('own'),
    rev: mk('rev', { kind: 'review', title: 'Review o/r#5: Theirs', pr_number: 5 }),
    work: mk('work', { pr_number: 6 }),
    myrev: mk('myrev', { kind: 'review', pr_number: 7 }),
    arch: mk('arch', { archived_at: 'z', done_at: 'z' }),
  };
  const prs = {
    a: pr(6, { author: 'bob', my_role: 'reviewer', task_ids: ['work'] }),
    b: pr(7, { author: 'Me', my_role: 'watching', task_ids: ['myrev'] }),
  };
  const me = { github: 'me' };
  it('decides by the linked PR author, else review => others', () => {
    expect(taskIsMine(ts.own, prs, me)).toBe(true);
    expect(taskIsMine(ts.rev, prs, me)).toBe(false);
    expect(taskIsMine(ts.work, prs, me)).toBe(false);
    expect(taskIsMine(ts.myrev, prs, me)).toBe(true);
    expect(taskIsMine(ts.myrev, prs, {})).toBe(false);
  });
  it('splits into two sections', () => {
    const s = buildSections('tasks', ts, [], [], '', false, { prs, me });
    expect(s.map((x) => [x.id, x.label, x.items.map((i) => i.taskId).sort()])).toEqual([
      ['tasks:mine', 'Mine', ['myrev', 'own']],
      ['tasks:others', "Others' PRs", ['rev', 'work']],
    ]);
  });
  it('is:mine / is:others / is:archived (alias is:archive)', () => {
    const ids = (f: string, extra = {}) => flatItems(buildSections('tasks', ts, [], [], f, false, { prs, me, ...extra })).map((i) => i.taskId).sort();
    expect(ids('is:others')).toEqual(['rev', 'work']);
    expect(ids('-is:others')).toEqual(['myrev', 'own']);
    expect(ids('is:mine')).toEqual(['myrev', 'own']);
    expect(ids('is:archived')).toEqual(['arch']);
    expect(ids('is:archive')).toEqual(['arch']);
    expect(ids('', { showArchived: true })).toContain('arch');
    expect(ids('-is:archived', { showArchived: true })).not.toContain('arch');
    expect(wantsArchived('is:archive')).toBe(true);
    expect(wantsArchived('-is:archived')).toBe(false);
  });
});
