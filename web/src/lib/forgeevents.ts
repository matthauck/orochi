// Plain-words rendering of forge event log rows (`GET /api/forge/events`).

import type { ForgeEventItem, ForgeStatus } from './types';

const str = (v: unknown) => (typeof v === 'string' ? v : '');

/** "Checks finished: failure", "Review: changes requested by @x", ... */
export function eventText(e: Pick<ForgeEventItem, 'kind' | 'event'>): string {
  const ev = e.event ?? {};
  const author = str(ev.author);
  const by = author ? ` by @${author}` : '';
  switch (e.kind) {
    case 'checks_completed': return `Checks finished: ${str(ev.conclusion) || 'done'}`;
    case 'review_submitted': return `Review: ${str(ev.state).replace(/_/g, ' ') || 'submitted'}${by}`;
    case 'comment_added': return `${ev.inline ? 'Inline comment' : 'Comment'}${by}`;
    case 'pushed_to_pr': return 'New commits pushed';
    case 'review_requested': return 'Review requested';
    case 'pr_merged': return 'Merged';
    case 'pr_closed': return 'Closed';
    case 'merge_conflict': return 'Merge conflict with the base branch';
    case 'pr_tracked': return 'Now tracked';
    case 'pr_watched': return ev.reason === 'team_reviewed' ? `Watching: a teammate reviewed for ${str(ev.team) ? `@${str(ev.team)}` : 'my team'}` : 'Watching (by hand)';
    case 'pr_unwatched': return 'Stopped watching';
    case 'pr_dropped': return ev.reason === 'gone' ? 'Forgotten: deleted or no access' : 'Forgotten: no search lists it any more';
    default: return e.kind.replace(/_/g, ' ');
  }
}

/** A forge's API traffic in one line (refreshes and requests in the last hour, hint outcomes),
 * or null when the daemon does not report it. */
export function activityText(f: ForgeStatus): string | null {
  const a = f.activity;
  if (!a) return null;
  const n = (x: number) => x.toLocaleString();
  const parts = [
    `last hour: ${n(a.polls_last_hour)} syncs, ${n(a.refreshes_last_hour)} PR refreshes, ${n(a.api_requests_last_hour)} API requests`,
  ];
  if (a.api_requests) parts.push(`${Math.round((100 * a.api_not_modified) / a.api_requests)}% not modified`);
  if (a.hints) {
    parts.push(`${n(a.hints)} hints (${n(a.hints_coalesced)} coalesced, ${n(a.hints_ignored)} ignored, ${n(a.hints_deferred)} deferred)`);
  }
  if (a.dirty_prs) parts.push(`${n(a.dirty_prs)} PRs to refetch lazily`);
  return parts.join(' · ');
}

/** Octobot state in plain words, or null when the forge has none configured. */
export function octobotText(f: ForgeStatus): { text: string; tone: 'ok' | 'warn' | 'err' | 'dim' } {
  const o = f.octobot;
  if (!o) return { text: 'octobot: not configured', tone: 'dim' };
  const why = o.last_error ? `: ${o.last_error}` : '';
  if (o.state === 'disabled') return { text: 'octobot: disabled', tone: 'dim' };
  if (o.state === 'locked') return { text: 'octobot: locked, needs the key passphrase', tone: 'warn' };
  if (o.state === 'connected') return { text: 'octobot: live', tone: 'ok' };
  if (o.state === 'connecting') return { text: 'octobot: connecting', tone: 'dim' };
  if (o.last_cause === 'config') return { text: `octobot: needs a config fix${why}`, tone: 'err' };
  return { text: `octobot: reconnecting${why}`, tone: 'warn' };
}
