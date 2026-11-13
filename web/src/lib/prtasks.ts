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

/** The PR's unfinished session of any kind (newest first): what `space w` reopens. */
export function anyActivePrTask(p: PrView | null, tasks: Record<string, TaskView>): TaskView | null {
  return tasksForPr(p, tasks).find((t) => !t.done_at) ?? null;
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

/** Label of a PR page button that starts or opens a session of `kind`. */
export function prTaskLabel(kind: 'review' | 'work', open: TaskView | null, starting: boolean, mine = false): string {
  if (starting) return 'Starting…';
  if (open) return kind === 'review' ? (mine ? 'Open self-review' : 'Open review') : 'Open work session';
  return kind === 'review' ? (mine ? 'Self-review' : 'Start review') : mine ? 'Address feedback' : 'Work on it';
}

/** `PrView` with `taskId` added to its linked tasks (the POST response, before `pr_updated` arrives). */
export function withTask(p: PrView, taskId: string): PrView {
  return p.task_ids.includes(taskId) ? p : { ...p, task_ids: [...p.task_ids, taskId] };
}

/** What a task that is still starting is doing, for badges and the transcript. */
export function startingLabel(phase: TaskView['starting']): string | null {
  return phase === 'clone' ? 'Waiting for clone…' : phase === 'worktree' ? 'Preparing worktree…' : phase === 'agent' ? 'Starting agent…' : null;
}

/** "Address feedback" only makes sense on my own PR, or when a work session on it is already open (then it just reopens it). */
export function canAddressPr(p: PrView | null, tasks: Record<string, TaskView>): boolean {
  return !!p && (p.my_role === 'author' || !!activePrTask(p, tasks, 'work'));
}
