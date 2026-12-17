<script lang="ts">
  import type { PrReason, PrView } from '../lib/types';

  /** Chips saying why a PR wants a look, from `PrView.signals.reasons` (docs/api-inbox.md). */
  let { pr, max = 3, size = 'sm' }: { pr: PrView; max?: number; size?: 'sm' | 'md' } = $props();

  type Tone = 'err' | 'warn' | 'ok' | 'info';
  const TONE: Record<PrReason, Tone> = {
    changes_requested: 'err', ci_failed: 'err', conflicts: 'err', review_requested: 'warn', new_comments: 'info',
    ready_to_merge: 'ok', merge_queued: 'ok', approved: 'ok', ci_pending: 'warn',
  };

  const chips = $derived.by(() => {
    const s = pr.signals;
    if (!s) return [];
    const label = (r: PrReason): { text: string; title: string } => {
      switch (r) {
        case 'changes_requested': return { text: 'changes requested', title: s.changes_requested_by.length ? `by ${s.changes_requested_by.map((a) => '@' + a).join(', ')}` : '' };
        case 'ci_failed': return { text: s.failed_checks.length ? `CI failed: ${s.failed_checks[0]}${s.checks_failed > 1 ? ` +${s.checks_failed - 1}` : ''}` : 'CI failed', title: s.failed_checks.join('\n') };
        case 'review_requested': return { text: 'review requested', title: 'A review is requested of you' };
        case 'new_comments': return { text: `${s.new_comments} new comment${s.new_comments === 1 ? '' : 's'}`, title: 'Comments and reviews by others since you last looked' };
        case 'conflicts': return { text: 'conflicts', title: 'Cannot be merged cleanly' };
        case 'ready_to_merge': return { text: 'ready to merge', title: 'Approved, checks green, no conflicts' };
        case 'merge_queued': return { text: 'in merge queue', title: 'GitHub merges it when its turn comes' };
        case 'approved': return { text: s.approvals.length ? `approved by ${s.approvals.length}` : 'approved', title: s.approvals.map((a) => '@' + a).join(', ') };
        case 'ci_pending': return { text: 'CI running', title: `${s.checks_pending} of ${s.checks_total} checks pending` };
      }
    };
    return s.reasons.map((r) => ({ r, ...label(r) }));
  });
  const shown = $derived(chips.slice(0, max));
  const rest = $derived(chips.slice(max));
</script>

{#each shown as c (c.r)}<span class="chip {TONE[c.r]} {size}" title={c.title}>{c.text}</span>{/each}
{#if rest.length}<span class="chip more {size}" title={rest.map((c) => c.text).join('\n')}>+{rest.length}</span>{/if}

<style>
  .chip { font-size: var(--fs-xs); border: 0; background: var(--ctl); border-radius: 9px; padding: 0 6px; white-space: nowrap; color: var(--fg-dim); line-height: 16px; }
  .chip.md { font-size: var(--fs-xs); line-height: 18px; padding: 0 8px; }
  .err { color: var(--err); border-color: var(--err); }
  .warn { color: var(--warn); border-color: var(--warn); }
  .ok { color: var(--ok); border-color: var(--ok); }
  .info { color: var(--accent); border-color: var(--accent); }
  .more { color: var(--fg-faint); }
</style>
