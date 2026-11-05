<script lang="ts">
  import type { AgentState, Turn } from '../lib/types';
  let { state = null, turn = null }: { state?: AgentState | null; turn?: Turn | null } = $props();
  const label: Record<AgentState, string> = {
    running: 'running',
    waiting_permission: 'needs approval',
    waiting_input: 'waiting input',
    idle: 'idle',
    errored: 'errored',
    stopped: 'stopped',
  };
</script>

{#if state}<span class="b s-{state}"><i></i>{label[state]}</span>{/if}
{#if turn}<span class="b t-{turn}">{turn === 'me' ? 'your turn' : turn}</span>{/if}

<style>
  .b {
    display: inline-flex; align-items: center; gap: 4px;
    font-size: 10.5px; line-height: 16px; padding: 0 6px;
    border-radius: 8px; border: 1px solid var(--border-strong);
    color: var(--fg-dim); white-space: nowrap;
  }
  i { width: 6px; height: 6px; border-radius: 50%; background: var(--fg-faint); }
  .s-running i { background: var(--accent); animation: pulse 1.2s ease-in-out infinite; }
  .s-waiting_permission, .s-waiting_input { color: var(--warn); border-color: color-mix(in srgb, var(--warn) 50%, transparent); }
  .s-waiting_permission i, .s-waiting_input i { background: var(--warn); }
  .s-idle i { background: var(--ok); }
  .s-errored { color: var(--err); border-color: color-mix(in srgb, var(--err) 50%, transparent); }
  .s-errored i { background: var(--err); }
  .t-me { background: var(--accent); border-color: var(--accent); color: var(--accent-fg); font-weight: 600; }
  @keyframes pulse { 50% { opacity: 0.3; } }
  @media (prefers-reduced-motion: reduce) { .s-running i { animation: none; } }
</style>
