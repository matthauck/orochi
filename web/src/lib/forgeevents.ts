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
    default: return e.kind.replace(/_/g, ' ');
  }
}

/** Octobot state in plain words, or null when the forge has none configured. */
export function octobotText(f: ForgeStatus): { text: string; tone: 'ok' | 'warn' | 'err' | 'dim' } {
  const o = f.octobot;
  if (!o) return { text: 'octobot: not configured', tone: 'dim' };
  const why = o.last_error ? `: ${o.last_error}` : '';
  if (o.state === 'disabled') return { text: 'octobot: disabled', tone: 'dim' };
  if (o.state === 'connected') return { text: 'octobot: live', tone: 'ok' };
  if (o.state === 'connecting') return { text: 'octobot: connecting', tone: 'dim' };
  if (o.last_cause === 'config') return { text: `octobot: needs a config fix${why}`, tone: 'err' };
  return { text: `octobot: reconnecting${why}`, tone: 'warn' };
}
