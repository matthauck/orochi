// One primary status signal per list row (calm rows: title, quiet meta, a single coloured word).

import { subworkShort, subworkSummary } from './subwork';
import type { AgentState, AgentStatus, InboxItem, PrReason, PrView, TaskView } from './types';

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
const PR_ORDER: PrReason[] = ['conflicts', 'ci_failed', 'changes_requested', 'review_requested', 'new_comments', 'ready_to_merge', 'approved', 'ci_pending'];
const PR_TONE: Record<PrReason, Tone> = {
  changes_requested: 'err', ci_failed: 'err', conflicts: 'err', review_requested: 'warn', new_comments: 'info',
  ready_to_merge: 'ok', approved: 'ok', ci_pending: 'dim',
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

const STATE_TEXT: Record<AgentState, [string, Tone]> = {
  running: ['running', 'info'], waiting_permission: ['needs approval', 'warn'], waiting_input: ['waiting for you', 'warn'],
  idle: ['idle', 'dim'], errored: ['errored', 'err'], stopped: ['stopped', 'dim'],
};
const STATUS_SIGNAL: Record<AgentStatus, { text: string; tone: Tone }> = {
  needs_input: { text: 'waiting for you', tone: 'warn' }, done: { text: 'ready for review', tone: 'ok' }, blocked: { text: 'blocked', tone: 'err' },
  waiting: { text: 'waiting', tone: 'dim' },
};
/** `done`: review tasks submitted their review; work not on GitHub yet is not ready for review. */
function doneSignal(t: TaskView): { text: string; tone: Tone } {
  // Nothing left to do on a submitted review: grey. Green is for an approved PR of your own.
  // ...unless it found nothing: then approving the PR is up to me.
  if (t.ship_state === 'your_verdict') return { text: 'your verdict', tone: 'warn' };
  if (t.kind === 'review') return { text: 'review submitted', tone: 'dim' };
  if (t.ship_state === 'unpushed') return { text: 'ready to push', tone: 'warn' };
  if (t.ship_state === 'no_pr') return { text: 'ready for PR', tone: 'warn' };
  if (t.ship_state === 'in_review') return { text: 'waiting on review', tone: 'dim' };
  if (t.ship_state === 'approved') return { text: 'approved', tone: 'ok' };
  if (t.ship_state === 'conflicts') return { text: 'merge conflict', tone: 'err' };
  if (t.ship_state === 'ci_failed') return { text: 'CI failed', tone: 'err' };
  if (t.ship_state === 'changes_requested') return { text: 'changes requested', tone: 'warn' };
  return STATUS_SIGNAL.done;
}
/** `questions`: how many of the task's pending permissions are AskUserQuestion prompts. */
export function taskSignal(t: TaskView, questions = 0): Signal | null {
  if (t.archived_at) return { text: 'archived', tone: 'dim' };
  if (t.done_at) return { text: 'done', tone: 'dim' };
  if (t.starting) return { text: t.starting === 'clone' ? 'waiting for clone' : t.starting === 'worktree' ? 'preparing worktree' : 'starting agent', tone: 'info', live: true };
  if (t.pending_permissions > 0 && questions >= t.pending_permissions) return { text: 'has a question', tone: 'warn' };
  if (t.pending_permissions > 0) return { text: t.pending_permissions === 1 ? 'needs approval' : `${t.pending_permissions} need approval`, tone: 'warn' };
  // A merged PR is the end of the line, whatever the agent last said (unless it is working again).
  if (t.ship_state === 'merged' && t.agent_state !== 'running') return { text: 'merged', tone: 'merged' };
  // A review task posts its review itself, so `done` there means it was submitted.
  // A running agent held in the ci_status tool is waiting, not working.
  if (t.agent_state === 'running' && t.waiting_on === 'ci') return { text: 'waiting on CI', tone: 'info', live: true };
  const st = t.agent_status && t.agent_state !== 'running'
    ? (t.agent_status === 'done' ? doneSignal(t) : STATUS_SIGNAL[t.agent_status])
    : null;
  if (st) {
    const sub = subworkShort(t.activity);
    return { ...st, ...(t.agent_status_reason ? { title: t.agent_status_reason } : {}), ...(sub ? { sub, subFull: subworkSummary(t.activity) ?? sub } : {}) };
  }
  if (!t.agent_state) return null;
  const [text, tone] = STATE_TEXT[t.agent_state];
  const sub = subworkShort(t.activity);
  return { text, tone, live: t.agent_state === 'running', ...(sub ? { sub, subFull: subworkSummary(t.activity) ?? sub } : {}) };
}
