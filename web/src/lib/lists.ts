// Builds the left-hand list (inbox / tasks / board / tree) as flat navigable items grouped in sections.

import { prKey } from './reduce';
import { isSnoozed } from './snooze';
import type { Draft, IgnoringEntry, InboxGroup, InboxItem, PersonTag, PrRef, PrView, Repo, TaskView, Turn } from './types';

export type ListMode = 'inbox' | 'prs' | 'tasks' | 'board' | 'tree' | 'ignoring' | 'drafts';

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
  /** M4: draft this row opens (inbox draft items, Drafts view). */
  draftId: string | null;
  draft: Draft | null;
  /** Timestamp the item has been waiting since (for the "waiting time" column). */
  since: string | null;
}
export interface Section {
  id: string;
  label: string;
  items: ListItem[];
}

export const GROUP_ORDER: InboxGroup[] = [
  'agent_needs_me', 'drafts_to_approve', 'my_prs', 'review_requests', 'watching',
];
export const GROUP_LABEL: Record<InboxGroup, string> = {
  agent_needs_me: 'Agent needs me',
  drafts_to_approve: 'Drafts to approve',
  my_prs: 'My PRs',
  review_requests: 'Review requests',
  watching: 'Watching',
};

/** Group of an inbox item; falls back to `kind` for payloads without the M3 `group` field. */
export function groupOf(i: InboxItem): InboxGroup {
  if (i.group) return i.group;
  switch (i.kind) {
    case 'draft': return 'drafts_to_approve';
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
  if (group === 'review_requests' || group === 'watching') {
    const r = authorRank(a.author_tags) - authorRank(b.author_tags);
    if (r !== 0) return r;
  }
  return a.since < b.since ? -1 : a.since > b.since ? 1 : 0;
}

const TURN_LABEL: Record<Turn, string> = {
  me: 'My turn',
  agent: 'Agent working',
  others: 'Waiting on others',
  nobody: 'Quiet',
};
const TURN_ORDER: Turn[] = ['me', 'agent', 'others', 'nobody'];

const byUpdated = (a: TaskView, b: TaskView) => (a.updated_at < b.updated_at ? 1 : -1);

function taskItem(t: TaskView): ListItem {
  return { key: `t:${t.id}`, taskId: t.id, task: t, inbox: null, pr: null, prView: null, draftId: null, draft: null, since: t.waiting_since };
}

export interface ListExtras {
  /** M3: mirrored PRs (for state/draft/CI badges and the snoozed section). */
  prs?: Record<string, PrView>;
  /** Show the "Snoozed" section (snoozed tasks and PRs, hidden otherwise). */
  showSnoozed?: boolean;
  /** Ignoring report entries (list mode `ignoring`). */
  ignoring?: IgnoringEntry[];
  /** M4: drafts by id (inbox rows and the Drafts view). */
  drafts?: Record<string, Draft>;
  now?: number;
  /** List archived tasks too (they are hidden otherwise, whatever `showDone` says). */
  showArchived?: boolean;
  /** Sort of PR rows (inbox and PRs view). */
  sort?: PrSort;
}

// ---- filter language: free text plus `key:value` terms (author:, repo:, label:, is:, role:); `-` negates ----

export interface FilterTerm {
  key: string;
  value: string;
  neg: boolean;
}
export interface ParsedFilter {
  text: string;
  terms: FilterTerm[];
}
export const FILTER_KEYS = ['author', 'repo', 'label', 'is', 'role'];
export const IS_VALUES = [
  'draft', 'failing', 'passing', 'pending', 'approved', 'changes', 'unseen', 'seen', 'mine', 'review',
  'snoozed', 'conflicts', 'ready', 'new', 'muted',
];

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

/** Does PR `p` satisfy one term? `now` decides snooze. */
export function prTermMatches(p: PrView, t: FilterTerm, now = Date.now()): boolean {
  const s = p.signals;
  let r: boolean;
  switch (t.key) {
    case 'author': r = p.author.toLowerCase().includes(t.value.replace(/^@/, '')); break;
    case 'repo': r = `${p.owner}/${p.repo}`.toLowerCase().includes(t.value); break;
    case 'label': r = (s?.labels ?? []).some((l) => l.toLowerCase().includes(t.value)); break;
    case 'role': r = p.my_role === t.value; break;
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

const PRS_SECTIONS: Array<[string, string, (p: PrView) => boolean]> = [
  ['mine', 'My PRs', (p) => p.my_role === 'author'],
  ['reviewing', 'Reviewing', (p) => p.my_role === 'reviewer'],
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
    kind: p.group === 'review_requests' ? 'review_request' : p.group === 'watching' ? 'watching' : 'pr_activity',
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
    draftId: i.draft_id ?? null,
    draft: i.draft_id ? (extra.drafts?.[i.draft_id] ?? null) : null,
    since: i.since,
  });
  const draftRow = (d: Draft): ListItem => ({
    key: `d:${d.id}`, taskId: d.task_id, task: d.task_id ? (tasks[d.task_id] ?? null) : null, inbox: null,
    pr: d.pr, prView: d.pr ? (prs[prKey(d.pr)] ?? null) : null, draftId: d.id, draft: d, since: d.created_at,
  });
  const all = Object.values(tasks).filter((t) => (t.archived_at ? !!extra.showArchived : showDone || !t.done_at));
  const f = filter.trim().toLowerCase();
  const match = (t: TaskView) =>
    !f ||
    `${t.title} ${t.branch ?? ''} ${t.repo_name ?? ''} ${t.pr_number ?? ''}`.toLowerCase().includes(f);

  let sections: Section[];
  if (mode === 'inbox') {
    sections = GROUP_ORDER.map((g) => ({
      id: g,
      label: GROUP_LABEL[g],
      items: inbox
        .filter((i) => groupOf(i) === g && !i.snoozed_until)
        .sort((a, b) => compareInbox(g, a, b))
        .map(rowOf),
    }));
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
    // Every open mirrored PR, by my role. Snoozed PRs and PRs by muted authors (unless I'm asked to
    // review them) are hidden behind the "show snoozed" toggle and land in their own sections.
    const open = Object.values(prs).filter((p) => p.state === 'open');
    const isSnz = (p: PrView) => p.snoozed || isSnoozed(p, now);
    const isMuted = (p: PrView) => p.author_tags.includes('mute') && !p.review_requested && p.my_role !== 'author';
    const live = open.filter((p) => !isSnz(p) && !isMuted(p));
    const placed = new Set<PrView>();
    const sort = extra.sort ?? 'newest';
    const rows = (list: PrView[]) => sortPrRows(list.map((p) => rowOf(prAsInboxItem(p, p.last_activity))), sort === 'default' ? 'newest' : sort);
    sections = PRS_SECTIONS.map(([id, label, pred]) => {
      const mine = live.filter((p) => !placed.has(p) && pred(p));
      mine.forEach((p) => placed.add(p));
      return { id, label, items: rows(mine) };
    });
    if (extra.showSnoozed) {
      sections.push({ id: 'snoozed', label: 'Snoozed', items: rows(open.filter(isSnz)) });
      sections.push({ id: 'muted', label: 'Muted authors', items: rows(open.filter((p) => !isSnz(p) && isMuted(p))) });
    }
  } else if (mode === 'drafts') {
    const all = Object.values(extra.drafts ?? {});
    const pending = all.filter((d) => d.status === 'pending' || d.status === 'approving');
    const decided = all.filter((d) => d.status === 'approved' || d.status === 'discarded');
    sections = [
      { id: 'pending', label: 'Pending approval', items: pending.sort((a, b) => (a.created_at < b.created_at ? -1 : 1)).map(draftRow) },
      { id: 'decided', label: 'Decided', items: decided.sort((a, b) => ((a.decided_at ?? a.updated_at) < (b.decided_at ?? b.updated_at) ? 1 : -1)).slice(0, 30).map(draftRow) },
    ];
  } else if (mode === 'ignoring') {
    sections = [
      {
        id: 'ignoring',
        label: 'Review requests not opened',
        items: (extra.ignoring ?? []).map((e) => rowOf(prAsInboxItem(e.pr, e.requested_since))),
      },
    ];
  } else if (mode === 'tasks') {
    sections = [{ id: 'all', label: 'Tasks', items: all.sort(byUpdated).map(taskItem) }];
  } else if (mode === 'board') {
    sections = TURN_ORDER.map((turn) => ({
      id: turn,
      label: TURN_LABEL[turn],
      items: all
        .filter((t) => t.turn === turn)
        .sort(turn === 'me' ? (a, b) => ((a.waiting_since ?? '') < (b.waiting_since ?? '') ? -1 : 1) : byUpdated)
        .map(taskItem),
    }));
  } else {
    const ids = new Set(all.map((t) => t.repo_id));
    const known = repos.filter((r) => ids.has(r.id));
    sections = known.map((r) => ({
      id: r.id,
      label: r.full_name ?? r.name,
      items: all.filter((t) => t.repo_id === r.id).sort(byUpdated).map(taskItem),
    }));
    const orphans = all.filter((t) => !known.some((r) => r.id === t.repo_id));
    if (orphans.length) sections.push({ id: 'other', label: 'Other', items: orphans.map(taskItem) });
  }
  const pf = parseFilter(filter);
  if (pf.text || pf.terms.length) {
    sections = sections.map((s) => ({
      ...s,
      items: s.items.filter((i) => {
        if (i.draft) return !pf.terms.length && `${i.draft.title} ${i.draft.kind} ${i.draft.source}`.toLowerCase().includes(pf.text);
        if (i.task) return !pf.terms.length && match(i.task);
        const text = i.prView
          ? prText(i.prView)
          : `${i.inbox?.title ?? ''} ${i.inbox?.author ?? ''} ${i.pr ? `${i.pr.owner}/${i.pr.repo}#${i.pr.number}` : ''}`.toLowerCase();
        return rowMatchesFilter(pf, text, i.prView, now);
      }),
    }));
  }
  return sections.filter((s) => s.items.length > 0);
}

export const flatItems = (sections: Section[]): ListItem[] => sections.flatMap((s) => s.items);
