// Client-side mirror of the daemon's PrView.signals derivation (crates/orochi-daemon/src/pr_signals.rs).
// Used only by the mock backend, so mock mode shows the same "why is this here" chips as a real daemon.

import type { PrDetail, PrReason, PrSignals, PrView } from './types';

type Core = Pick<PrView, 'review_state' | 'ci_state' | 'review_requested' | 'draft' | 'last_seen'> & { state?: PrView['state'] };

export function computeSignals(v: Core, d: PrDetail, me: string): PrSignals {
  const latest = new Map<string, { who: string; state: string }>();
  for (const r of [...d.reviews].sort((a, b) => a.id - b.id)) {
    const k = r.author.toLowerCase();
    if (r.state === 'approved' || r.state === 'changes_requested') latest.set(k, { who: r.author, state: r.state });
    else if (r.state === 'dismissed') latest.delete(k);
  }
  const decided = [...latest.values()].sort((a, b) => a.who.toLowerCase().localeCompare(b.who.toLowerCase()));
  const isMe = (a: string) => a.toLowerCase() === me.toLowerCase();
  const events: Array<{ at: string | null; by: string }> = [
    ...d.comments.map((c) => ({ at: c.created_at, by: c.author })),
    ...d.threads.flatMap((t) => t.comments.map((c) => ({ at: c.created_at, by: c.author }))),
    ...d.reviews.filter((r) => r.body.trim() && r.state !== 'pending').map((r) => ({ at: r.submitted_at, by: r.author })),
  ];
  const newComments = events.filter((e) => !isMe(e.by)).filter((e) => (v.last_seen ? !!e.at && e.at > v.last_seen : true)).length;
  const conflicts = d.mergeable === false || d.mergeable_state === 'dirty';
  const approved = v.review_state === 'approved';
  const blocked = ['blocked', 'behind', 'draft'].includes(d.mergeable_state ?? '');
  const reasons: PrReason[] = [];
  if (v.review_state === 'changes_requested') reasons.push('changes_requested');
  if (v.ci_state === 'failure') reasons.push('ci_failed');
  if (v.review_requested) reasons.push('review_requested');
  if (newComments > 0) reasons.push('new_comments');
  if (conflicts) reasons.push('conflicts');
  if (d.merge_queued && v.state === 'open') reasons.push('merge_queued');
  else if (approved && !v.draft && d.mergeable === true && !conflicts && !blocked && (v.ci_state === 'success' || v.ci_state === 'none')) reasons.push('ready_to_merge');
  else if (approved) reasons.push('approved');
  if (v.ci_state === 'pending') reasons.push('ci_pending');
  return {
    labels: d.labels ?? [],
    mergeable: d.mergeable,
    mergeable_state: d.mergeable_state,
    merge_queued: d.merge_queued ?? false,
    checks_total: d.checks.total,
    checks_passed: d.checks.passed,
    checks_failed: d.checks.failed,
    checks_pending: d.checks.pending,
    failed_checks: d.checks.failed_names.slice(0, 5),
    approvals: decided.filter((x) => x.state === 'approved').map((x) => x.who),
    changes_requested_by: decided.filter((x) => x.state === 'changes_requested').map((x) => x.who),
    open_threads: d.threads.filter((t) => !t.is_resolved).length,
    comment_count: events.length,
    new_comments: newComments,
    additions: d.additions ?? 0,
    deletions: d.deletions ?? 0,
    changed_files: d.changed_files ?? 0,
    reasons: v.state && v.state !== 'open' ? [] : reasons,
  };
}
