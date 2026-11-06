<script lang="ts">
  import type { AgentState, Turn } from '../lib/types';
  let { state = null, turn = null, question = false }: { state?: AgentState | null; turn?: Turn | null; question?: boolean } = $props();
  const label: Record<AgentState, string> = {
    running: 'Running',
    waiting_permission: 'Needs approval',
    waiting_input: 'Waiting for you',
    idle: 'Idle',
    errored: 'Errored',
    stopped: 'Stopped',
  };
</script>

{#if state}<span class="b s-{state}"><i></i>{state === 'waiting_permission' && question ? 'Has a question' : label[state]}</span>{/if}
{#if turn === 'me'}<span class="b t-me">Your turn</span>{/if}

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
  .t-me { background: var(--accent); color: var(--accent-fg); }
  @keyframes pulse { 50% { opacity: 0.3; } }
</style>
