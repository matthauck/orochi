<script lang="ts">
  import type { AgentState, AgentStatus, ShipState, StartPhase, TaskKind, Turn } from '../lib/types';
  import { startingLabel } from '../lib/prtasks';
  let { state = null, turn = null, question = false, status = null, reason = null, kind = null, ship = null, starting = null }: {
    state?: AgentState | null; turn?: Turn | null; question?: boolean; status?: AgentStatus | null; reason?: string | null; kind?: TaskKind | null; ship?: ShipState | null; starting?: StartPhase | null;
  } = $props();
  const statusLabel: Record<AgentStatus, string> = { needs_input: 'Waiting for you', done: 'Ready for review', blocked: 'Blocked', waiting: 'Waiting' };
  // A finished work task whose changes are not on GitHub yet is not ready for review.
  const doneLabel = $derived(kind === 'review' ? 'Review submitted' : ship === 'unpushed' ? 'Ready to push' : ship === 'no_pr' ? 'Ready for PR' : ship === 'in_review' ? 'Waiting on review' : ship === 'approved' ? 'Approved' : ship === 'ci_failed' ? 'CI failed' : ship === 'changes_requested' ? 'Changes requested' : ship === 'conflicts' ? 'Merge conflict' : statusLabel.done);
  const shipWarn = $derived(status === 'done' && kind !== 'review' && (ship === 'unpushed' || ship === 'no_pr' || ship === 'changes_requested'));
  // The agent's own verdict replaces "Idle"/"Waiting for you" once its turn is over.
  const verdict = $derived(status && state !== 'running' && state !== 'waiting_permission' ? status : null);
  const label: Record<AgentState, string> = {
    running: 'Running',
    waiting_permission: 'Needs approval',
    waiting_input: 'Waiting for you',
    idle: 'Idle',
    errored: 'Errored',
    stopped: 'Stopped',
  };
</script>

{#if starting}<span class="b s-starting" role="status"><span class="spin" aria-hidden="true"></span>{startingLabel(starting)}</span>
{:else if ship === 'merged' && state !== 'running' && state !== 'waiting_permission'}<span class="b v-merged"><i></i>Merged</span>
{:else if state && verdict}<span class="b v-{verdict}" class:v-ship={shipWarn} class:v-wait={status === 'done' && (kind === 'review' || ship === 'in_review')} class:v-fail={status === 'done' && kind !== 'review' && (ship === 'ci_failed' || ship === 'conflicts')} title={reason ?? ''}><i></i>{verdict === 'done' ? doneLabel : statusLabel[verdict]}{#if reason}<span class="why"> · {reason}</span>{/if}</span>
{:else if state}<span class="b s-{state}"><i></i>{state === 'waiting_permission' && question ? 'Has a question' : label[state]}</span>{/if}
{#if turn === 'me' && !starting}<span class="b t-me">Your turn</span>{/if}

<style>
  .b {
    display: inline-flex; align-items: center; gap: 6px;
    font-size: var(--fs-xs); font-weight: 600; line-height: 20px; padding: 0 9px;
    border-radius: var(--r-pill); background: var(--bg-sunk); color: var(--fg-dim); white-space: nowrap;
  }
  i { width: 7px; height: 7px; border-radius: 50%; background: var(--fg-faint); }
  .s-running { background: var(--accent-soft); color: var(--accent); }
  .s-running i { background: var(--accent); animation: pulse 1.2s ease-in-out infinite; }
  .s-waiting_permission, .s-waiting_input { background: var(--warn-soft); color: var(--warn); }
  .s-waiting_permission i, .s-waiting_input i { background: var(--warn); }
  .s-errored { background: var(--err-soft); color: var(--err); }
  .s-errored i { background: var(--err); }
  .s-idle i { background: var(--ok); }
  .v-needs_input { background: var(--warn-soft); color: var(--warn); }
  .v-needs_input i { background: var(--warn); }
  .v-done { background: var(--ok-soft, var(--bg-sunk)); color: var(--ok); }
  .v-done i { background: var(--ok); }
  .v-done.v-ship { background: var(--warn-soft); color: var(--warn); }
  .v-done.v-ship i { background: var(--warn); }
  .v-done.v-wait { background: var(--bg-sunk); color: var(--fg-dim); }
  .v-done.v-wait i { background: var(--fg-faint); }
  .v-done.v-fail { background: var(--err-soft); color: var(--err); }
  .v-done.v-fail i { background: var(--err); }
  .v-merged { background: color-mix(in srgb, var(--merged) 14%, transparent); color: var(--merged); }
  .v-merged i { background: var(--merged); }
  .v-blocked { background: var(--err-soft); color: var(--err); }
  .v-blocked i { background: var(--err); }
  .v-waiting i { background: var(--fg-faint); }
  .why { font-weight: 400; overflow: hidden; text-overflow: ellipsis; max-width: 38ch; }
  .t-me { background: var(--accent); color: var(--accent-fg); }
  .s-starting { background: var(--accent-soft); color: var(--accent); }
  .spin { width: 10px; height: 10px; border-radius: 50%; border: 2px solid currentColor; border-right-color: transparent; animation: spin 0.8s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  @keyframes pulse { 50% { opacity: 0.3; } }
</style>
