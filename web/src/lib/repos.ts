// Pure helpers for the Repos page.

import { remoteHost } from './lists';
import { repoLabel } from './repoclone';
import type { PrView, Repo, Slot, TaskView } from './types';

export interface RepoRow {
  repo: Repo;
  label: string;
  host: string;
  /** Tasks that are neither done nor archived. */
  openTasks: number;
  /** Open (not merged / closed) mirrored PRs in this repo. */
  openPrs: number;
}

/** Tasks not done and not archived, by repo id. */
export function openTaskCounts(tasks: Iterable<TaskView>): Map<string, number> {
  const m = new Map<string, number>();
  for (const t of tasks) if (!t.done_at && !t.archived_at) m.set(t.repo_id, (m.get(t.repo_id) ?? 0) + 1);
  return m;
}

/** Open PRs by lower-case `owner/repo`. */
export function openPrCounts(prs: Iterable<PrView>): Map<string, number> {
  const m = new Map<string, number>();
  for (const p of prs) {
    if (p.state !== 'open') continue;
    const k = `${p.owner}/${p.repo}`.toLowerCase();
    m.set(k, (m.get(k) ?? 0) + 1);
  }
  return m;
}

/** One row per repo, sorted by name. */
export function repoRows(repos: Repo[], tasks: Iterable<TaskView>, prs: Iterable<PrView>): RepoRow[] {
  const tc = openTaskCounts(tasks);
  const pc = openPrCounts(prs);
  return repos
    .map((repo) => {
      const label = repoLabel(repo);
      return { repo, label, host: remoteHost(repo.remote_url), openTasks: tc.get(repo.id) ?? 0, openPrs: pc.get(label.toLowerCase()) ?? 0 };
    })
    .sort((a, b) => (a.label.toLowerCase() < b.label.toLowerCase() ? -1 : a.label.toLowerCase() > b.label.toLowerCase() ? 1 : 0));
}

/** "2 / 5 leased" (+ ", 1 dirty"); null while the slots are unknown. */
export function slotText(slots: Slot[] | undefined): string | null {
  if (!slots) return null;
  const leased = slots.filter((s) => s.state === 'leased').length;
  const dirty = slots.filter((s) => s.state === 'dirty').length;
  return `${leased} / ${slots.length} leased${dirty ? `, ${dirty} dirty` : ''}`;
}
