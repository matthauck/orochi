import type { DrainStatus, Notice } from './types';

/** `Restart pending: waiting on 3 subagents / background jobs` (or `Restart pending` when nothing runs). */
export function drainText(d: Pick<DrainStatus, 'running'>): string {
  if (d.running <= 0) return 'Restart pending';
  return `Restart pending: waiting on ${d.running} subagent${d.running === 1 ? '' : 's'} / background job${d.running === 1 ? '' : 's'}`;
}

/** The one line the transcript shows for a message orochi sent the agent (`Notice::label`). */
export const NOTICE_LABELS: Record<Notice, string> = {
  restart_pending: 'Restart pending: asked the agent to wrap up',
  restart_cancelled: 'Restart cancelled: told the agent to carry on',
  restarted: 'orochi restarted: asked the agent to continue',
  restart_stopped_work: 'orochi restarted: told the agent which subagents / background jobs it stopped',
  status_line_missing: 'orochi asked the agent for its status line',
  stop_hook_blocked: 'A Stop hook of the repo asked the agent to continue',
  subtask_stopped: 'A subtask stopped: told the agent',
  subtask_shared: 'A subtask shared report items: told the agent',
  temp_dir_large: 'Large temp directory: asked the agent to tidy it',
};

/** The label of a notice, or a generic one for a kind this client does not know yet. */
export const noticeLabel = (n: string): string => NOTICE_LABELS[n as Notice] ?? 'Message from orochi';
