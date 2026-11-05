// Builds the left-hand list (inbox / tasks / board / tree) as flat navigable items grouped in sections.

import { prKey } from './reduce';
import { isSnoozed } from './snooze';
import type { Draft, IgnoringEntry, InboxGroup, InboxItem, PersonTag, PrRef, PrView, Repo, TaskView, Turn } from './types';

export type ListMode = 'inbox' | 'tasks' | 'board' | 'tree' | 'ignoring' | 'drafts';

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
  const all = Object.values(tasks).filter((t) => showDone || !t.done_at);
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
    if (extra.showSnoozed) {
      const snoozedTasks = Object.values(tasks)
        .filter((t) => !t.done_at && isSnoozed(t, now))
        .map(taskItem);
      const snoozedPrs = Object.values(prs)
        .filter((p) => p.state === 'open' && (p.snoozed || isSnoozed(p, now)))
        .map((p) => rowOf(prAsInboxItem(p, p.attention_since ?? p.last_activity)));
      sections.push({ id: 'snoozed', label: 'Snoozed', items: [...snoozedTasks, ...snoozedPrs] });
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
  if (f) {
    sections = sections.map((s) => ({
      ...s,
      items: s.items.filter((i) =>
        i.draft ? `${i.draft.title} ${i.draft.kind} ${i.draft.source}`.toLowerCase().includes(f) : i.task ? match(i.task) : `${i.inbox?.title ?? ''} ${i.inbox?.author ?? ''} ${i.pr ? `${i.pr.owner}/${i.pr.repo}#${i.pr.number}` : ''}`.toLowerCase().includes(f),
      ),
    }));
  }
  return sections.filter((s) => s.items.length > 0);
}

export const flatItems = (sections: Section[]): ListItem[] => sections.flatMap((s) => s.items);
