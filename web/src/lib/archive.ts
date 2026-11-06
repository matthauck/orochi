// Pure helpers for archiving and deleting tasks (docs/api.md "Archive and delete").

import type { TaskDeleteSummary, TaskView } from './types';

/** Why a task cannot be archived or deleted yet (null = it can). Mirrors the server's 409. */
export function notDoneReason(t: Pick<TaskView, 'done_at'> | null | undefined, verb: 'delete'): string | null {
  if (!t) return 'No task selected';
  return t.done_at ? null : `This task is still active: archive it first (A), then ${verb} it`;
}

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

/** Lines for the delete confirm dialog: what goes, what stays. */
export function deleteSummaryLines(s: TaskDeleteSummary): { remove: string[]; keep: string[] } {
  const remove = [
    plural(s.sessions, 'session'),
    plural(s.turns, 'turn'),
    plural(s.transcript_entries, 'transcript entry', 'transcript entries'),
    plural(s.comments, 'comment'),
    plural(s.permissions, 'permission record'),
    plural(s.snapshot_refs, 'snapshot ref'),
  ];
  if (s.drafts_removed) remove.push(plural(s.drafts_removed, 'pending or discarded draft'));
  const keep: string[] = [];
  const b = s.branch;
  if (b.action === 'deleted') remove.push(`local branch ${b.name}${b.reason ? ` (${b.reason})` : ''}`);
  else if (b.action === 'kept') keep.push(`Kept branch ${b.name}${b.reason ? ` (${b.reason})` : ''}`);
  if (s.drafts_kept) keep.push(`${plural(s.drafts_kept, 'approved draft')} (history)`);
  if (s.audit_kept) keep.push('audit log entries (history)');
  return { remove, keep };
}
