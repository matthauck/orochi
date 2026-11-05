// Builds the left-hand list (inbox / tasks / board / tree) as flat navigable items grouped in sections.

import type { InboxItem, Repo, TaskView, Turn } from './types';

export type ListMode = 'inbox' | 'tasks' | 'board' | 'tree';

export interface ListItem {
  key: string;
  taskId: string | null;
  task: TaskView | null;
  inbox: InboxItem | null;
  /** Timestamp the item has been waiting since (for the "waiting time" column). */
  since: string | null;
}
export interface Section {
  id: string;
  label: string;
  items: ListItem[];
}

const GROUPS: Array<{ id: string; label: string; kinds: InboxItem['kind'][] }> = [
  { id: 'agent', label: 'Agent needs me', kinds: ['permission', 'turn_finished', 'error'] },
  { id: 'drafts', label: 'Drafts to approve', kinds: ['draft'] },
  { id: 'prs', label: 'My PRs', kinds: ['pr_activity'] },
  { id: 'reviews', label: 'Review requests', kinds: ['review_request'] },
  { id: 'watching', label: 'Watching', kinds: ['watching'] },
];

const TURN_LABEL: Record<Turn, string> = {
  me: 'My turn',
  agent: 'Agent working',
  others: 'Waiting on others',
  nobody: 'Quiet',
};
const TURN_ORDER: Turn[] = ['me', 'agent', 'others', 'nobody'];

const byUpdated = (a: TaskView, b: TaskView) => (a.updated_at < b.updated_at ? 1 : -1);

function taskItem(t: TaskView): ListItem {
  return { key: `t:${t.id}`, taskId: t.id, task: t, inbox: null, since: t.waiting_since };
}

export function buildSections(
  mode: ListMode,
  tasks: Record<string, TaskView>,
  inbox: InboxItem[],
  repos: Repo[],
  filter = '',
  showDone = false,
): Section[] {
  const all = Object.values(tasks).filter((t) => showDone || !t.done_at);
  const f = filter.trim().toLowerCase();
  const match = (t: TaskView) =>
    !f ||
    `${t.title} ${t.branch ?? ''} ${t.repo_name ?? ''} ${t.pr_number ?? ''}`.toLowerCase().includes(f);

  let sections: Section[];
  if (mode === 'inbox') {
    sections = GROUPS.map((g) => ({
      id: g.id,
      label: g.label,
      items: inbox
        .filter((i) => g.kinds.includes(i.kind) && !i.snoozed_until)
        .sort((a, b) => (a.since < b.since ? -1 : 1))
        .map(
          (i): ListItem => ({
            key: `i:${i.id}`,
            taskId: i.task_id,
            task: i.task_id ? (tasks[i.task_id] ?? null) : null,
            inbox: i,
            since: i.since,
          }),
        ),
    }));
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
      items: s.items.filter((i) => (i.task ? match(i.task) : (i.inbox?.title ?? '').toLowerCase().includes(f))),
    }));
  }
  return sections.filter((s) => s.items.length > 0);
}

export const flatItems = (sections: Section[]): ListItem[] => sections.flatMap((s) => s.items);
