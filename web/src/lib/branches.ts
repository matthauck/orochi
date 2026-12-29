// A task's related branches / PRs (`GET /api/tasks/:id/branches`), for its PR tab. Pure.
import type { TaskBranch } from './types';

/** `#7`, or `owner/name#7` when the PR is not in the task's own repo; null without a PR. */
export const taskPrRef = (t: { pr_number: number | null; pr_repo?: string }): string | null =>
  t.pr_number != null ? `${t.pr_repo ?? ''}#${t.pr_number}` : null;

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
    prLabel: b.pr ? `${b.pr.repo}#${b.pr.number}` : taskPrRef(b),
    prTitle: b.pr?.title ?? null,
    state: b.pr ? (b.pr.state === 'open' && b.pr.draft ? 'draft' : b.pr.state) : null,
    url: b.pr?.html_url || null,
  }));
}
