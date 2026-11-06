// Tasks started from a pull request (review / work sessions), and how a PR row or page shows
// them. Pure: callers pass the store's task map.
import type { PrView, TaskView } from './types';
import { taskSignal, type Signal } from './rowsignal';

/** Linked, unarchived tasks of `p`: unfinished first, then newest first. */
export function tasksForPr(p: PrView | null, tasks: Record<string, TaskView>): TaskView[] {
  if (!p) return [];
  return p.task_ids
    .map((id) => tasks[id])
    .filter((t): t is TaskView => !!t && !t.archived_at)
    .sort((a, b) => Number(!!a.done_at) - Number(!!b.done_at) || b.created_at.localeCompare(a.created_at));
}

/** The unfinished task of `kind` on `p`, if any (newest first): reopen it instead of starting another. */
export function activePrTask(p: PrView | null, tasks: Record<string, TaskView>, kind: 'review' | 'work'): TaskView | null {
  return tasksForPr(p, tasks).find((t) => t.kind === kind && !t.done_at) ?? null;
}

export const sessionKindLabel = (t: TaskView): string => (t.kind === 'review' ? 'Review' : 'Work');

/**
 * Badge for a PR row: the most relevant unfinished linked session. `text` is the short kind
 * ("review"; the tone and pulse carry its state), `title` the full "review · running".
 */
export function prSessionBadge(p: PrView | null, tasks: Record<string, TaskView>): (Signal & { taskId: string }) | null {
  const t = tasksForPr(p, tasks).find((x) => !x.done_at);
  if (!t) return null;
  const s = taskSignal(t);
  const kind = sessionKindLabel(t).toLowerCase();
  return { text: kind, title: s ? `${kind} · ${s.text}` : kind, tone: s?.tone ?? 'dim', live: s?.live, taskId: t.id };
}
