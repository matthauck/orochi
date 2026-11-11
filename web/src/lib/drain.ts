import type { DrainStatus } from './types';

/** `Restart pending: waiting on 3 subagents / background jobs` (or `Restart pending` when nothing runs). */
export function drainText(d: Pick<DrainStatus, 'running'>): string {
  if (d.running <= 0) return 'Restart pending';
  return `Restart pending: waiting on ${d.running} subagent${d.running === 1 ? '' : 's'} / background job${d.running === 1 ? '' : 's'}`;
}
