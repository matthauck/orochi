import type { Repo, RepoClone } from './types';

export const repoLabel = (r: Pick<Repo, 'full_name' | 'name'>) => r.full_name ?? r.name;

const PHASE: Record<NonNullable<RepoClone['phase']>, string> = { clone: 'cloning', fetch: 'fetching', worktrees: 'creating worktrees' };

/** One line for a repo's background clone: `cloning 43% · Receiving objects`, `clone failed`. */
export function cloneText(c: RepoClone | null | undefined): string | null {
  if (!c) return null;
  if (c.state === 'failed') return 'clone failed';
  const head = c.phase ? PHASE[c.phase] : 'cloning';
  const pct = c.percent != null ? ` ${c.percent}%` : '';
  return `${head}${pct}${c.message ? ` · ${c.message}` : ''}`;
}

export const cloningRepos = (repos: Repo[]) => repos.filter((r) => r.clone?.state === 'cloning');
