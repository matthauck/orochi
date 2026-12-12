// Builds the left-hand list (inbox / prs / tasks) as flat navigable items grouped in sections.

import { prKey } from './reduce';
import { isSnoozed } from './snooze';
import type { IgnoringEntry, InboxGroup, InboxItem, PersonTag, PrRef, PrView, Repo, TaskView } from './types';

export type ListMode = 'inbox' | 'prs' | 'tasks' | 'ignoring';

/** Order of PR rows: the daemon's inbox order, newest forge activity first, or oldest first. */
export type PrSort = 'default' | 'newest' | 'oldest';
export const PR_SORTS: PrSort[] = ['default', 'newest', 'oldest'];
export const PR_SORT_LABEL: Record<PrSort, string> = { default: 'smart order', newest: 'newest activity', oldest: 'oldest activity' };

export interface ListItem {
  key: string;
  taskId: string | null;
  task: TaskView | null;
  inbox: InboxItem | null;
  /** M3: PR this row opens (inbox PR items, snoozed PRs, ignoring report). */
  pr: PrRef | null;
  prView: PrView | null;
  /** Timestamp the item has been waiting since (for the "waiting time" column). */
  since: string | null;
  /** Tasks list: how deep the row sits under a parent task listed above it (0 or absent = top). */
  depth?: number;
  /** Tasks list: how many task rows are nested under this one (at any depth), when any. */
  kids?: number;
}
export interface Section {
  id: string;
  label: string;
  items: ListItem[];
}

export const GROUP_ORDER: InboxGroup[] = [
  'agent_needs_me', 'my_prs', 'review_requests', 'team_review_requests', 'watching',
];
export const GROUP_LABEL: Record<InboxGroup, string> = {
  agent_needs_me: 'Agent needs me',
  my_prs: 'My PRs',
  review_requests: 'Review requests',
  team_review_requests: 'Team review requests',
  watching: 'Watching',
};

/** Group of an inbox item; falls back to `kind` for payloads without the M3 `group` field. */
export function groupOf(i: InboxItem): InboxGroup {
  if (i.group) return i.group;
  switch (i.kind) {
    case 'pr_activity': return 'my_prs';
    case 'review_request': return 'review_requests';
    case 'watching': return 'watching';
    default: return 'agent_needs_me';
  }
}

/** priority tag = 0, watch = 1, otherwise 2 (docs/api-m3.md "Inbox"). */
export function authorRank(tags: PersonTag[] | undefined): number {
  if (tags?.includes('priority')) return 0;
  if (tags?.includes('watch')) return 1;
  return 2;
}

/** Order within a group: review_requests/watching by author rank then age; the rest oldest first. */
export function compareInbox(group: InboxGroup, a: InboxItem, b: InboxItem): number {
  if (group === 'review_requests' || group === 'team_review_requests' || group === 'watching') {
    const r = authorRank(a.author_tags) - authorRank(b.author_tags);
    if (r !== 0) return r;
  }
  return a.since < b.since ? -1 : a.since > b.since ? 1 : 0;
}

const byUpdated = (a: TaskView, b: TaskView) => (a.updated_at < b.updated_at ? 1 : -1);
const byCreated = (a: TaskView, b: TaskView) => (a.created_at < b.created_at ? 1 : a.created_at > b.created_at ? -1 : a.id < b.id ? 1 : -1);

/** Order of the Tasks list: newest created first (rows stay put while agents work), or most recent activity first. */
export type TaskSort = 'created' | 'activity';
export const TASK_SORTS: TaskSort[] = ['created', 'activity'];
export const TASK_SORT_LABEL: Record<TaskSort, string> = { created: 'newest first', activity: 'recent activity' };

function taskItem(t: TaskView): ListItem {
  return { key: `t:${t.id}`, taskId: t.id, task: t, inbox: null, pr: null, prView: null, since: t.waiting_since };
}

export interface ListExtras {
  /** M3: mirrored PRs (for state/draft/CI badges and the snoozed section). */
  prs?: Record<string, PrView>;
  /** Show the "Snoozed" section (snoozed tasks and PRs, hidden otherwise). */
  showSnoozed?: boolean;
  /** Ignoring report entries (list mode `ignoring`). */
  ignoring?: IgnoringEntry[];
  now?: number;
  /** List archived tasks too (they are hidden otherwise, whatever `showDone` says). */
  showArchived?: boolean;
  /** Sort of PR rows (inbox and PRs view). */
  sort?: PrSort;
  /** Tasks list order (default `created`). */
  taskSort?: TaskSort;
  /** PRs view only: order by a table column instead of the role sections (one flat section). */
  colSort?: PrColSort | null;
  /** Tasks and PRs lists: one section per repo instead of the default sections. */
  groupByRepo?: boolean;
  /** My login per forge id (`ForgeStatus.me`): decides which tasks are on my own PRs. */
  me?: Record<string, string | null>;
}

/** Lists that can be grouped by repo. */
export const GROUPABLE: readonly ListMode[] = ['tasks', 'prs'];
export const repoSectionId = (fullName: string) => `repo:${fullName.toLowerCase()}`;
export const isRepoSection = (id: string) => id.startsWith('repo:');

/** Sortable columns of the PR table (`updated` is the existing PrSort, see app.svelte `sortTableBy`). */
export type PrCol = 'title' | 'repo' | 'author' | 'role' | 'size';
export interface PrColSort { col: PrCol; dir: 'asc' | 'desc' }

const ROLE_RANK: Record<string, number> = { author: 0, reviewer: 1, mentioned: 2, watching: 3 };
export function prColValue(p: PrView | null, col: PrCol): string | number {
  if (!p) return '';
  switch (col) {
    case 'title': return p.title.toLowerCase();
    case 'repo': return `${p.owner}/${p.repo}`.toLowerCase();
    case 'author': return p.author.toLowerCase();
    case 'role': return ROLE_RANK[p.my_role] ?? 9;
    case 'size': return (p.signals?.additions ?? 0) + (p.signals?.deletions ?? 0);
  }
}
export function sortByCol(rows: ListItem[], cs: PrColSort): ListItem[] {
  const m = cs.dir === 'asc' ? 1 : -1;
  return [...rows].sort((a, b) => {
    const x = prColValue(a.prView, cs.col), y = prColValue(b.prView, cs.col);
    return (x < y ? -1 : x > y ? 1 : 0) * m;
  });
}

// ---- filter language: free text plus `key:value` terms (author:, repo:, label:, is:, role:, host:); `-` negates ----

export interface FilterTerm {
  key: string;
  value: string;
  neg: boolean;
}
export interface ParsedFilter {
  text: string;
  terms: FilterTerm[];
}
export const FILTER_KEYS = ['author', 'repo', 'label', 'is', 'role', 'host'];
export const IS_VALUES = [
  'draft', 'failing', 'passing', 'pending', 'approved', 'changes', 'unseen', 'seen', 'mine', 'review',
  'snoozed', 'conflicts', 'ready', 'new', 'muted', 'watched', 'open', 'closed', 'merged',
];

/** Does the filter ask for merged or closed PRs (`is:merged` / `is:closed`, not negated)? Lists
 * show open PRs only otherwise. */
export const wantsClosedPrs = (raw: string | ParsedFilter): boolean =>
  (typeof raw === 'string' ? parseFilter(raw) : raw).terms.some((t) => t.key === 'is' && !t.neg && (t.value === 'closed' || t.value === 'merged'));
/** `is:` values of the Tasks list (`archive` is an alias of `archived`). */
export const TASK_IS_VALUES = ['archived', 'archive', 'mine', 'others'];

/** Does the filter ask for archived tasks (`is:archived` / `is:archive`, not negated)? */
export const wantsArchived = (raw: string): boolean =>
  parseFilter(raw).terms.some((t) => t.key === 'is' && !t.neg && (t.value === 'archived' || t.value === 'archive'));
/** Does the filter ask for drafts (`is:draft`, not negated)? The inbox hides drafts otherwise. */
export const wantsDrafts = (raw: string): boolean => parseFilter(raw).terms.some((t) => t.key === 'is' && !t.neg && t.value === 'draft');

/**
 * `title` without a leading reference to PR `number` that the row's meta line already shows:
 * `owner/repo#42: Fix it`, `repo#42: Fix it`, `Review owner/repo#42: Fix it` and `PR owner/repo#42: Fix it`
 * all become `Fix it`. Anything else is returned unchanged.
 */
export function stripPrRef(title: string, number: number | null | undefined): string {
  if (number == null) return title;
  const m = /^(?:(?:Review|PR) )?(\S+): (.+)$/s.exec(title);
  if (!m) return title;
  const tag = `#${number}`;
  const rest = m[2].trimStart();
  return m[1].length > tag.length && m[1].endsWith(tag) && rest ? rest : title;
}

/** Main line of a list row: the task title, else the inbox title, without the PR reference the meta line repeats. */
export function rowTitle(it: Pick<ListItem, 'task' | 'inbox' | 'pr'>): string {
  if (it.task) return stripPrRef(it.task.title, it.task.pr_number);
  return stripPrRef(it.inbox?.title ?? '', it.pr?.number);
}

/** Tasks list sections: my own work (no PR, or a PR I authored), then work on other people's PRs. */
export const TASK_SECTIONS = [
  { id: 'tasks:mine', label: 'Mine' },
  { id: 'tasks:others', label: "Others' PRs" },
] as const;

/**
 * Is `t` on my own work? A linked PR decides (I am its author: my role, or my login on its forge);
 * without one, review tasks are on someone else's PR and everything else is mine.
 */
export function taskIsMine(t: TaskView, prs: Record<string, PrView>, me: Record<string, string | null> = {}): boolean {
  const p = Object.values(prs).find((x) => x.task_ids?.includes(t.id));
  if (p) return p.my_role === 'author' || (!!me[p.forge] && me[p.forge]!.toLowerCase() === p.author.toLowerCase());
  return t.kind !== 'review';
}

export function parseFilter(raw: string): ParsedFilter {
  const words: string[] = [];
  const terms: FilterTerm[] = [];
  for (const w of raw.trim().split(/\s+/).filter(Boolean)) {
    const m = /^(-?)([a-z]+):(.+)$/i.exec(w);
    if (m && FILTER_KEYS.includes(m[2].toLowerCase())) {
      terms.push({ key: m[2].toLowerCase(), value: m[3].toLowerCase(), neg: m[1] === '-' });
    } else words.push(w);
  }
  return { text: words.join(' ').toLowerCase(), terms };
}

/** Is the exact term (`key:value`, optionally negated) in the filter text? */
export function hasTerm(raw: string, key: string, value: string, neg = false): boolean {
  const want = `${neg ? '-' : ''}${key}:${value}`.toLowerCase();
  return raw.trim().split(/\s+/).some((w) => w.toLowerCase() === want);
}

/** Remove every `key:value` / `-key:value` token, then add `key:value` (or `-key:value`) unless `set` is null. The text stays the single source of truth. */
export function setTerm(raw: string, key: string, value: string, set: 'pos' | 'neg' | null): string {
  const re = new RegExp(`^-?${key}:${value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}$`, 'i');
  const words = raw.trim().split(/\s+/).filter((w) => w && !re.test(w));
  if (set) words.push(`${set === 'neg' ? '-' : ''}${key}:${value}`);
  return words.join(' ');
}

/** Three-way state of `is:draft` in the filter text. */
export function draftMode(raw: string): 'show' | 'hide' | 'only' {
  return hasTerm(raw, 'is', 'draft') ? 'only' : hasTerm(raw, 'is', 'draft', true) ? 'hide' : 'show';
}

/** Hosts a filter currently requires (`host:x`, positive). */
export function activeHost(raw: string): string | null {
  const t = parseFilter(raw).terms.find((x) => x.key === 'host' && !x.neg);
  return t ? t.value : null;
}

/** Host of a PR's forge: from its web URL, else the forge id (lower-case). */
export function prHost(p: Pick<PrView, 'html_url' | 'forge'>): string {
  try {
    return new URL(p.html_url).host.toLowerCase();
  } catch {
    return (p.forge ?? '').toLowerCase();
  }
}

/** Host of a git remote (`https://h/o/r.git`, `git@h:o/r.git`, `ssh://git@h:22/o/r`), or ''. */
export function remoteHost(url: string | null | undefined): string {
  if (!url) return '';
  const u = url.trim();
  const scp = /^[^@/\s]+@([^:/\s]+):/.exec(u);
  if (scp) return scp[1].toLowerCase();
  try {
    return new URL(u).host.toLowerCase();
  } catch {
    return '';
  }
}

/** Does PR `p` satisfy one term? `now` decides snooze. */
export function prTermMatches(p: PrView, t: FilterTerm, now = Date.now()): boolean {
  const s = p.signals;
  let r: boolean;
  switch (t.key) {
    case 'author': r = p.author.toLowerCase().includes(t.value.replace(/^@/, '')); break;
    case 'repo': r = `${p.owner}/${p.repo}`.toLowerCase().includes(t.value); break;
    case 'label': r = (s?.labels ?? []).some((l) => l.toLowerCase().includes(t.value)); break;
    case 'role': r = p.my_role === t.value; break;
    case 'host': r = prHost(p).includes(t.value); break;
    case 'is':
      switch (t.value) {
        case 'draft': r = p.draft; break;
        case 'failing': r = p.ci_state === 'failure'; break;
        case 'passing': r = p.ci_state === 'success'; break;
        case 'pending': r = p.ci_state === 'pending'; break;
        case 'approved': r = p.review_state === 'approved'; break;
        case 'changes': r = p.review_state === 'changes_requested'; break;
        case 'unseen': r = p.unseen; break;
        case 'seen': r = !p.unseen; break;
        case 'mine': r = p.my_role === 'author'; break;
        case 'review': r = p.review_requested; break;
        case 'snoozed': r = p.snoozed || isSnoozed(p, now); break;
        case 'conflicts': r = !!s?.reasons.includes('conflicts'); break;
        case 'ready': r = !!s?.reasons.includes('ready_to_merge'); break;
        case 'new': r = (s?.new_comments ?? 0) > 0; break;
        case 'muted': r = p.author_tags.includes('mute'); break;
        case 'watched': r = !!p.watch_until && Date.parse(p.watch_until) > now; break;
        case 'open': r = p.state === 'open'; break;
        case 'closed': r = p.state === 'closed'; break;
        case 'merged': r = p.state === 'merged'; break;
        default: r = false;
      }
      break;
    default: r = false;
  }
  return t.neg ? !r : r;
}

export const prText = (p: PrView) =>
  `${p.title} ${p.author} ${p.owner}/${p.repo}#${p.number} ${p.head_ref} ${(p.signals?.labels ?? []).join(' ')}`.toLowerCase();

/** Filter match for a row that may carry a PR. Rows without a PR only match when every term is negated. */
export function rowMatchesFilter(f: ParsedFilter, text: string, p: PrView | null, now = Date.now()): boolean {
  if (f.text && !text.includes(f.text)) return false;
  if (!f.terms.length) return true;
  if (!p) return f.terms.every((t) => t.neg);
  return f.terms.every((t) => prTermMatches(p, t, now));
}

const PRS_SECTIONS: Array<[string, string, (p: PrView, now: number) => boolean]> = [
  ['mine', 'My PRs', (p) => p.my_role === 'author'],
  ['reviewing', 'Reviewing', (p) => p.my_role === 'reviewer'],
  // Kept although no search lists them: watched by hand, or a teammate reviewed for my team.
  ['watched', 'Watching', (p, now) => !!p.watch_until && Date.parse(p.watch_until) > now],
  ['involved', 'Involved', () => true],
];

function sortPrRows(rows: ListItem[], sort: PrSort | undefined): ListItem[] {
  if (!sort || sort === 'default') return rows;
  const at = (i: ListItem) => i.prView?.last_activity ?? i.since ?? '';
  return [...rows].sort((a, b) => (sort === 'newest' ? (at(a) < at(b) ? 1 : -1) : at(a) < at(b) ? -1 : 1));
}

/** Inbox-shaped row for a PR that is not in the inbox (snoozed list, ignoring report). */
export function prAsInboxItem(p: PrView, since: string): InboxItem {
  return {
    id: `pr:${prKey(p)}`,
    kind: p.group === 'review_requests' || p.group === 'team_review_requests' ? 'review_request' : p.group === 'watching' ? 'watching' : 'pr_activity',
    task_id: null,
    permission_id: null,
    title: p.title,
    since,
    snoozed_until: p.snoozed_until,
    group: p.group ?? 'watching',
    pr: { forge: p.forge, owner: p.owner, repo: p.repo, number: p.number },
    author: p.author,
    author_tags: p.author_tags,
    reason: null,
  };
}

export function buildSections(
  mode: ListMode,
  tasks: Record<string, TaskView>,
  inbox: InboxItem[],
  repos: Repo[],
  filter = '',
  showDone = false,
  extra: ListExtras = {},
): Section[] {
  const prs = extra.prs ?? {};
  const now = extra.now ?? Date.now();
  const rowOf = (i: InboxItem): ListItem => ({
    key: `i:${i.id}`,
    taskId: i.task_id,
    task: i.task_id ? (tasks[i.task_id] ?? null) : null,
    inbox: i,
    pr: i.pr ?? null,
    prView: i.pr ? (prs[prKey(i.pr)] ?? null) : null,
    since: i.since,
  });
  const pf = parseFilter(filter);
  const isTerm = (v: string, neg: boolean) => pf.terms.some((t) => t.key === 'is' && t.neg === neg && (t.value === v || (v === 'archived' && t.value === 'archive')));
  // `is:archived` lists archived tasks (only them); `-is:archived` hides them even with "show archived" on.
  const onlyArchived = isTerm('archived', false);
  const all = Object.values(tasks).filter((t) =>
    onlyArchived ? !!t.archived_at : t.archived_at ? !!extra.showArchived && !isTerm('archived', true) : showDone || !t.done_at,
  );
  const mineOf = (t: TaskView) => taskIsMine(t, prs, extra.me);
  const match = (t: TaskView) =>
    !pf.text ||
    `${t.title} ${t.branch ?? ''} ${t.repo_name ?? ''} ${t.pr_number ?? ''}`.toLowerCase().includes(pf.text);

  let sections: Section[];
  if (mode === 'inbox') {
    // Drafts are hidden unless the filter asks for them (`is:draft`; the term then keeps only drafts).
    const drafts = wantsDrafts(filter);
    sections = GROUP_ORDER.flatMap((g) => {
      const rows = inbox.filter((i) => groupOf(i) === g && !i.snoozed_until && (drafts || !i.draft)).sort((a, b) => compareInbox(g, a, b));
      return g === 'team_review_requests' ? teamSections(rows).map((s) => ({ ...s, items: s.items.map(rowOf) })) : [{ id: g, label: GROUP_LABEL[g], items: rows.map(rowOf) }];
    });
    sections = sections.map((sec) => ({ ...sec, items: sortPrRows(sec.items, extra.sort) }));
    if (extra.showSnoozed) {
      const snoozedTasks = Object.values(tasks)
        .filter((t) => !t.done_at && !t.archived_at && isSnoozed(t, now))
        .map(taskItem);
      const snoozedPrs = Object.values(prs)
        .filter((p) => p.state === 'open' && (p.snoozed || isSnoozed(p, now)))
        .map((p) => rowOf(prAsInboxItem(p, p.attention_since ?? p.last_activity)));
      sections.push({ id: 'snoozed', label: 'Snoozed', items: [...snoozedTasks, ...snoozedPrs] });
    }
  } else if (mode === 'prs') {
    // Every open mirrored PR (or, asked for, merged/closed ones), by my role. Snoozed PRs and PRs by muted authors (unless I'm asked to
    // review them) are hidden behind the "show snoozed" toggle and land in their own sections.
    // `is:merged` / `is:closed` bring in PRs that are no longer open (the filter then narrows them).
    const withClosed = wantsClosedPrs(pf);
    const open = Object.values(prs).filter((p) => withClosed || p.state === 'open');
    const isSnz = (p: PrView) => p.snoozed || isSnoozed(p, now);
    const isMuted = (p: PrView) => p.author_tags.includes('mute') && !p.review_requested && p.my_role !== 'author';
    const live = open.filter((p) => !isSnz(p) && !isMuted(p));
    const placed = new Set<PrView>();
    const sort = extra.sort ?? 'newest';
    const rows = (list: PrView[]) => sortPrRows(list.map((p) => rowOf(prAsInboxItem(p, p.last_activity))), sort === 'default' ? 'newest' : sort);
    sections = PRS_SECTIONS.map(([id, label, pred]) => {
      const mine = live.filter((p) => !placed.has(p) && pred(p, now));
      mine.forEach((p) => placed.add(p));
      return { id, label, items: rows(mine) };
    });
    if (extra.showSnoozed) {
      sections.push({ id: 'snoozed', label: 'Snoozed', items: rows(open.filter(isSnz)) });
      sections.push({ id: 'muted', label: 'Muted authors', items: rows(open.filter((p) => !isSnz(p) && isMuted(p))) });
    }
    if (extra.colSort) {
      const cs = extra.colSort;
      sections = [{ id: 'all', label: 'Pull requests', items: sortByCol(sections.flatMap((x) => x.items), cs) }];
    }
  } else if (mode === 'ignoring') {
    sections = [
      {
        id: 'ignoring',
        label: 'Unopened review requests',
        items: (extra.ignoring ?? []).map((e) => rowOf(prAsInboxItem(e.pr, e.requested_since))),
      },
    ];
  } else {
    const sorted = all.sort(extra.taskSort === 'activity' ? byUpdated : byCreated);
    // A child task goes in its top-most listed ancestor's section, so a group stays together.
    const byId = new Map(all.map((t) => [t.id, t]));
    const rootOf = (t: TaskView) => {
      const seen = new Set<string>();
      let r = t;
      while (r.parent_id && byId.has(r.parent_id) && !seen.has(r.id)) {
        seen.add(r.id);
        r = byId.get(r.parent_id)!;
      }
      return r;
    };
    sections = TASK_SECTIONS.map(({ id, label }) => ({
      id,
      label,
      items: sorted.filter((t) => mineOf(rootOf(t)) === (id === 'tasks:mine')).map(taskItem),
    }));
  }
  if (extra.groupByRepo && GROUPABLE.includes(mode)) sections = groupRows(mode, sections, repos);
  const repoHost = new Map(repos.map((r) => [r.id, remoteHost(r.remote_url)]));
  // Tasks carry a host (via their repo's remote) and `is:archived|mine|others`; other terms never match a task (unless negated).
  const taskMatches = (t: TaskView) =>
    match(t) && pf.terms.every((term) => {
      let hit: boolean;
      if (term.key === 'host') hit = (repoHost.get(t.repo_id) ?? '').includes(term.value);
      else if (term.key === 'is' && (term.value === 'archived' || term.value === 'archive')) hit = !!t.archived_at;
      else if (term.key === 'is' && term.value === 'mine') hit = mineOf(t);
      else if (term.key === 'is' && term.value === 'others') hit = !mineOf(t);
      else return term.neg;
      return term.neg ? !hit : hit;
    });
  if (pf.text || pf.terms.length) {
    sections = sections.map((s) => ({
      ...s,
      items: s.items.filter((i) => {
        if (i.task) return taskMatches(i.task);
        const text = i.prView
          ? prText(i.prView)
          : `${i.inbox?.title ?? ''} ${i.inbox?.author ?? ''} ${i.pr ? `${i.pr.owner}/${i.pr.repo}#${i.pr.number}` : ''}`.toLowerCase();
        return rowMatchesFilter(pf, text, i.prView, now);
      }),
    }));
  }
  if (mode === 'tasks') sections = sections.map((s) => ({ ...s, items: nestTasks(s.items) }));
  return sections.filter((s) => s.items.length > 0);
}

/**
 * Put each task row right under its parent's row (at any depth, siblings kept in their order),
 * with `depth` set. A row whose parent is not in `rows` (archived, filtered out, another
 * section) stays a top-level row where it was.
 */
export function nestTasks(rows: ListItem[]): ListItem[] {
  const present = new Set(rows.map((r) => r.taskId).filter((id): id is string => !!id));
  const kids = new Map<string, ListItem[]>();
  const tops: ListItem[] = [];
  for (const r of rows) {
    const p = r.task?.parent_id;
    if (p && present.has(p) && p !== r.taskId) kids.set(p, [...(kids.get(p) ?? []), r]);
    else tops.push(r);
  }
  if (!kids.size) return rows;
  const out: ListItem[] = [];
  const placed = new Set<string>();
  const walk = (r: ListItem, depth: number) => {
    if (r.taskId) {
      if (placed.has(r.taskId)) return;
      placed.add(r.taskId);
    }
    out.push(depth ? { ...r, depth } : r);
    for (const k of (r.taskId && kids.get(r.taskId)) || []) walk(k, depth + 1);
  };
  tops.forEach((r) => walk(r, 0));
  // A cycle (the daemon refuses them) would leave rows unplaced: list them at the top.
  for (const r of rows) if (r.taskId && !placed.has(r.taskId)) walk(r, 0);
  // Count each row's nested rows (the ones right after it, deeper than it).
  for (let i = 0; i < out.length; i++) {
    const d = out[i].depth ?? 0;
    let j = i + 1;
    while (j < out.length && (out[j].depth ?? 0) > d) j++;
    if (j > i + 1) out[i] = { ...out[i], kids: j - i - 1 };
  }
  return out;
}

/** Task rows with the rows nested under a collapsed task (ids in `collapsed`) left out. */
export function collapseSubtasks(sections: Section[], collapsed: readonly string[]): Section[] {
  if (!collapsed.length) return sections;
  const set = new Set(collapsed);
  return sections.map((s) => {
    const items: ListItem[] = [];
    let hideBelow: number | null = null;
    for (const it of s.items) {
      const d = it.depth ?? 0;
      if (hideBelow !== null && d > hideBelow) continue;
      hideBelow = it.kids && it.taskId && set.has(it.taskId) ? d : null;
      items.push(it);
    }
    return items.length === s.items.length ? s : { ...s, items };
  });
}

/** Regroup the rows of `sections` (order kept) into one section per repo, sorted by name; tasks of unknown repos go last in "Other". */
function groupRows(mode: ListMode, sections: Section[], repos: Repo[]): Section[] {
  const rows = sections.flatMap((s) => s.items);
  const label = new Map<string, string>();
  const groups = new Map<string, ListItem[]>();
  const add = (id: string, name: string, row: ListItem) => {
    label.set(id, name);
    groups.set(id, [...(groups.get(id) ?? []), row]);
  };
  for (const row of rows) {
    if (mode === 'prs') {
      const p = row.prView ?? row.pr;
      if (p) add(repoSectionId(`${p.owner}/${p.repo}`), `${p.owner}/${p.repo}`, row);
      else add('other', 'Other', row);
    } else {
      const r = repos.find((x) => x.id === row.task?.repo_id);
      if (r) add(repoSectionId(r.full_name ?? r.name), r.full_name ?? r.name, row);
      else add('other', 'Other', row);
    }
  }
  const ids = [...groups.keys()].filter((id) => id !== 'other').sort((a, b) => (label.get(a)! < label.get(b)! ? -1 : 1));
  if (groups.has('other')) ids.push('other');
  return ids.map((id) => ({ id, label: label.get(id)!, items: groups.get(id)! }));
}

/** Collapsible inbox sections: team review requests split by whether the PR author is on one of my teams. */
export const TEAM_SECTIONS: Array<{ id: 'teammates' | 'others'; label: string }> = [
  { id: 'teammates', label: 'From your teammates' },
  { id: 'others', label: 'Team requests' },
];
export const INBOX_COLLAPSIBLE: readonly string[] = TEAM_SECTIONS.map((s) => s.id);
/** Collapsible sections of the Tasks list (when not grouped by repo). */
export const TASK_COLLAPSIBLE: readonly string[] = TASK_SECTIONS.map((s) => s.id);

/** Split `team_review_requests` items into "From your teammates" then "Team requests" (order within kept; empty ones omitted). */
export function teamSections<T extends InboxItem>(rows: T[]): Array<{ id: string; label: string; items: T[] }> {
  return TEAM_SECTIONS.map(({ id, label }) => ({
    id,
    label,
    items: rows.filter((i) => !!i.from_teammate === (id === 'teammates')),
  })).filter((s) => s.items.length > 0);
}

/** Collapsed section ids from a stored JSON string (tolerates junk). */
export function parseCollapsed(raw: string | null | undefined): string[] {
  try {
    const v = JSON.parse(raw ?? '[]');
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : [];
  } catch {
    return [];
  }
}

export const flatItems = (sections: Section[]): ListItem[] => sections.flatMap((s) => s.items);

/** Sections that are never collapsible (a single synthetic section has no header to click). */
export const UNCOLLAPSIBLE = new Set(['all']);

/** Sections with the rows of collapsed ones emptied (headers stay so they can be re-expanded). */
export function applyCollapsed(sections: Section[], collapsed: readonly string[]): Section[] {
  if (!collapsed.length) return sections;
  const set = new Set(collapsed);
  return sections.map((s) => (set.has(s.id) && !UNCOLLAPSIBLE.has(s.id) ? { ...s, items: [] } : s));
}

/** Toggle a section id in a collapsed list (returns a new list). */
export function toggleCollapsed(collapsed: readonly string[], id: string): string[] {
  return collapsed.includes(id) ? collapsed.filter((x) => x !== id) : [...collapsed, id];
}

/** Id of the section a row key belongs to, or null. */
export function sectionOfKey(sections: Section[], key: string | null): string | null {
  if (!key) return null;
  return sections.find((s) => s.items.some((i) => i.key === key))?.id ?? null;
}

// ---- "New items above": only for rows that are logically new to this list view ----

/**
 * What a row is, independent of its key: the task and/or PR it is about. A PR row replaced by its
 * linked task's inbox item, or a task's "turn finished" item replaced by a permission item, keeps
 * an identity it shares with the row it replaced.
 */
export function rowIdentities(r: Pick<ListItem, 'key' | 'taskId' | 'pr'>): string[] {
  const ids: string[] = [];
  if (r.taskId) ids.push(`task:${r.taskId}`);
  if (r.pr) ids.push(`pr:${prKey(r.pr)}`);
  return ids.length ? ids : [`key:${r.key}`];
}

/** Rows seen per list view (mode) over the list's lifetime, and the view settings of the last render. */
export interface SeenRows {
  /** Mode, filter, sort, collapsed sections...: a change is the user's own doing, never "new items". */
  view: string | null;
  known: Map<string, Set<string>>;
}
export const emptySeenRows = (): SeenRows => ({ view: null, known: new Map() });

/**
 * Record a render of `rows` for list `mode` under view settings `view`. `shiftedBy` is the key of the
 * row the list was scrolled to keep in place because rows above it grew (null if nothing shifted).
 * Returns whether a row above it is new: none of its identities was ever rendered in this list view,
 * the view settings did not change, and the view had been rendered before (not the first load).
 * Rows that flap out and back, are re-keyed, or were hidden and re-shown are never "new".
 */
export function trackSeenRows(
  seen: SeenRows,
  mode: string,
  view: string,
  rows: ReadonlyArray<Pick<ListItem, 'key' | 'taskId' | 'pr'>>,
  shiftedBy: string | null,
): { seen: SeenRows; newAbove: boolean } {
  const known = seen.known.get(mode) ?? new Set<string>();
  let newAbove = false;
  if (shiftedBy && seen.view === view && known.size > 0) {
    const at = rows.findIndex((r) => r.key === shiftedBy);
    newAbove = rows.slice(0, Math.max(0, at)).some((r) => rowIdentities(r).every((id) => !known.has(id)));
  }
  const next = new Set(known);
  for (const r of rows) for (const id of rowIdentities(r)) next.add(id);
  const map = new Map(seen.known);
  map.set(mode, next);
  return { seen: { view, known: map }, newAbove };
}
