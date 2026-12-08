// Drag a task row onto another to group it there (`PATCH /api/tasks/:id` `parent_id`).
import type { TaskView } from './types';

/** The drag payload type: only rows of this list accept it. */
export const TASK_DRAG_TYPE = 'application/x-orochi-task';

/**
 * Where the task `dragId` may be dropped: onto `targetId` (a task id), or `null` for the top
 * level. Refused: itself, a task grouped under it (a cycle), and where it already is.
 */
export function canDropTask(tasks: Record<string, TaskView>, dragId: string, targetId: string | null): boolean {
  const t = tasks[dragId];
  if (!t) return false;
  if (targetId === null) return !!t.parent_id;
  if (targetId === dragId || t.parent_id === targetId || !tasks[targetId]) return false;
  const seen = new Set<string>();
  for (let p: string | null | undefined = targetId; p && !seen.has(p); p = tasks[p]?.parent_id) {
    if (p === dragId) return false;
    seen.add(p);
  }
  return true;
}
