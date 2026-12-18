// One primary status signal per list row (calm rows: title, quiet meta, a single coloured word).

import { subworkShort, subworkSummary } from './subwork';
import type { InboxItem, PrReason, PrView, TaskStatus, TaskView } from './types';

export type Tone = 'err' | 'warn' | 'ok' | 'info' | 'dim' | 'merged';
export interface Signal {
  text: string;
  tone: Tone;
  /** Extra tooltip: other signals that were folded away. */
  title?: string;
  /** Number of further signals not shown. */
  more?: number;
  /** Pulse the dot (agent is working). */
  live?: boolean;
  /** Running subagents / background tasks, compact (`2 agents · 1 bg`), shown as a small marker. */
  sub?: string;
  /** Full text for the marker's tooltip (`2 subagents · 1 background`). */
  subFull?: string;
}

/** Most urgent first. */
const PR_ORDER: PrReason[] = ['conflicts', 'ci_failed', 'changes_requested', 'review_requested', 'new_comments', 'merge_queued', 'ready_to_merge', 'approved', 'ci_pending'];
const PR_TONE: Record<PrReason, Tone> = {
  changes_requested: 'err', ci_failed: 'err', conflicts: 'err', review_requested: 'warn', new_comments: 'info',
  ready_to_merge: 'ok', merge_queued: 'ok', approved: 'ok', ci_pending: 'dim',
};
function prReasonText(r: PrReason, p: PrView): string {
  const s = p.signals;
  switch (r) {
    case 'changes_requested': return 'changes requested';
    case 'ci_failed': return 'CI failed';
    case 'conflicts': return 'conflicts';
    case 'review_requested': return 'review requested';
    case 'new_comments': return `${s?.new_comments ?? ''} new comment${s?.new_comments === 1 ? '' : 's'}`.trim();
    case 'ready_to_merge': return 'ready to merge';
    case 'merge_queued': return 'in merge queue';
    case 'approved': return 'approved';
    case 'ci_pending': return 'CI running';
  }
}
const INBOX_REASON: Record<string, [string, Tone]> = {
  changes_requested: ['changes requested', 'err'], ci_failed: ['CI failed', 'err'], approved: ['approved', 'ok'], conflicts: ['merge conflict', 'err'],
  activity: ['new activity', 'info'], new_activity: ['new activity', 'info'], review_requested: ['review requested', 'warn'],
  team_review_requested: ['team review requested', 'info'], your_verdict: ['your verdict', 'warn'],
};

export function prSignal(p: PrView | null, ib: InboxItem | null): Signal | null {
  const reasons = p?.signals?.reasons ?? [];
  if (p && reasons.length) {
    const sorted = [...reasons].sort((a, b) => PR_ORDER.indexOf(a) - PR_ORDER.indexOf(b));
    // An inbox row leads with why it is in the inbox (e.g. "approved" over "1 new comment").
    // ("approved" shows as "ready to merge" when that is what the PR's chips say.)
    let why = ib?.reason as PrReason | undefined;
    if (why === 'approved' && !sorted.includes(why) && sorted.includes('ready_to_merge')) why = 'ready_to_merge';
    if (why && sorted.includes(why)) sorted.splice(0, sorted.length, why, ...sorted.filter((r) => r !== why));
    const first = sorted[0];
    const rest = sorted.slice(1);
    return {
      text: prReasonText(first, p), tone: PR_TONE[first],
      more: rest.length || undefined, title: rest.length ? sorted.map((r) => prReasonText(r, p)).join('\n') : undefined,
    };
  }
  if (ib?.reason && INBOX_REASON[ib.reason]) return { text: INBOX_REASON[ib.reason][0], tone: INBOX_REASON[ib.reason][1] };
  if (p?.ci_state === 'failure') return { text: 'CI failed', tone: 'err' };
  if (p?.draft) return { text: 'draft', tone: 'dim' };
  return null;
}

/** One label per task status. `live` pulses the dot (the agent is working). */
const STATUS: Record<TaskStatus, { text: string; tone: Tone; live?: boolean }> = {
  archived: { text: 'archived', tone: 'dim' },
  done: { text: 'done', tone: 'dim' },
  starting: { text: 'starting agent', tone: 'info', live: true },
  needs_approval: { text: 'needs approval', tone: 'warn' },
  running: { text: 'running', tone: 'info', live: true },
  waiting_on_ci: { text: 'waiting on CI', tone: 'info', live: true },
  needs_input: { text: 'waiting for you', tone: 'warn' },
  blocked: { text: 'blocked', tone: 'err' },
  errored: { text: 'errored', tone: 'err' },
  merged: { text: 'merged', tone: 'merged' },
  waiting: { text: 'waiting', tone: 'dim' },
  your_verdict: { text: 'your verdict', tone: 'warn' },
  waiting_on_author: { text: 'waiting on author', tone: 'dim' },
  // Nothing left to do on a submitted review: grey. Green is for an approved PR of your own.
  review_submitted: { text: 'review submitted', tone: 'dim' },
  unpushed: { text: 'ready to push', tone: 'warn' },
  no_pr: { text: 'ready for PR', tone: 'warn' },
  in_review: { text: 'waiting on review', tone: 'dim' },
  queued: { text: 'in merge queue', tone: 'ok' },
  conflicts: { text: 'merge conflict', tone: 'err' },
  ci_failed: { text: 'CI failed', tone: 'err' },
  changes_requested: { text: 'changes requested', tone: 'warn' },
  approved: { text: 'approved', tone: 'ok' },
  ready: { text: 'ready for review', tone: 'ok' },
  idle: { text: 'idle', tone: 'dim' },
  stopped: { text: 'stopped', tone: 'dim' },
  new: { text: 'new', tone: 'dim' },
};
const STARTING: Record<string, string> = { clone: 'waiting for clone', worktree: 'preparing worktree', agent: 'starting agent' };

/**
 * The agent's reason no longer describes the task: a `waiting` / `idle` verdict that the PR has since
 * overtaken (in the merge queue, or CI settled), so "waiting on CI" would contradict the status shown.
 */
export function staleVerdict(t: TaskView): boolean {
  return (t.agent_status === 'waiting' || t.agent_status === 'idle')
    && !['waiting', 'idle', 'stopped'].includes(t.status);
}

/** The task's status as a row signal. `questions`: how many of its pending permissions are AskUserQuestion prompts. */
export function taskSignal(t: TaskView, questions = 0): Signal | null {
  const s = t.status;
  if (s === 'new' && !t.agent_state) return null;
  let text = STATUS[s].text;
  if (s === 'starting' && t.starting) text = STARTING[t.starting] ?? text;
  if (s === 'needs_approval' && t.pending_permissions > 0) {
    text = questions >= t.pending_permissions ? 'has a question'
      : t.pending_permissions === 1 ? 'needs approval' : `${t.pending_permissions} need approval`;
  }
  const out: Signal = { text, tone: STATUS[s].tone, ...(STATUS[s].live ? { live: true } : {}) };
  if (s === 'archived' || s === 'done' || s === 'starting' || s === 'needs_approval') return out;
  // The agent's own reason (from its verdict) as the tooltip.
  if (t.agent_status && t.agent_status_reason && s !== 'running' && s !== 'waiting_on_ci' && !staleVerdict(t)) out.title = t.agent_status_reason;
  const sub = subworkShort(t.activity);
  return sub ? { ...out, sub, subFull: subworkSummary(t.activity) ?? sub } : out;
}
