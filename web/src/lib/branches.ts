// A task's related branches / PRs (`GET /api/tasks/:id/branches`), for its PR tab. Pure.
import type { TaskBranch } from './types';

export interface BranchRow {
  branch: string;
  current: boolean;
  /** `repo#56`, or null when the branch has no PR. */
  prLabel: string | null;
  prTitle: string | null;
  /** open | merged | closed | draft, or null without a synced PR. */
  state: string | null;
  url: string | null;
}

/** Rows worth showing: nothing when the task only ever had its one current branch. */
export function relatedRows(bs: TaskBranch[]): BranchRow[] {
  if (bs.length < 2 && bs.every((b) => b.current)) return [];
  return bs.map((b) => ({
    branch: b.branch,
    current: b.current,
    prLabel: b.pr ? `${b.pr.repo}#${b.pr.number}` : b.pr_number != null ? `#${b.pr_number}` : null,
    prTitle: b.pr?.title ?? null,
    state: b.pr ? (b.pr.state === 'open' && b.pr.draft ? 'draft' : b.pr.state) : null,
    url: b.pr?.html_url || null,
  }));
}
