<script lang="ts">
  // A task's subagents under its row in the list (when expanded): a tree, each row opening that
  // subagent's conversation in the pane (`#/task/<id>/agent/<tool_use_id>`).
  import { listedSubagents, openAgent, store, ui } from '../lib/app.svelte';
  import { formatSeconds } from '../lib/activity';
  import { subagentTree } from '../lib/subagents';
  import type { SubWork, TaskView } from '../lib/types';

  let { task }: { task: TaskView } = $props();

  const rows = $derived(subagentTree({ subagents: listedSubagents(task), background: [] }, store.transcripts[task.id]));
  const running = $derived(rows.some((r) => r.w.status === 'running'));

  let nowMs = $state(Date.now());
  $effect(() => {
    if (!running) return;
    nowMs = Date.now();
    const t = setInterval(() => (nowMs = Date.now()), 1000);
    return () => clearInterval(t);
  });
  /** `1m 05s` while running; how long it took once finished. */
  const elapsed = (w: SubWork) => {
    const end = w.ended_at ? Date.parse(w.ended_at) : nowMs;
    const s = Math.max(0, Math.round((end - Date.parse(w.started_at)) / 1000));
    return Number.isFinite(s) ? formatSeconds(s) : '';
  };
  const label = (w: SubWork) => w.label || w.detail || 'Subagent';
  const isOpen = (id: string) => ui.taskId === task.id && ui.agent === id && ui.tab === 'transcript';
</script>

<ul class="tree" aria-label="Subagents of {task.title}">
  {#each rows as r (r.w.id)}
    {@const w = r.w}
    <li>
      <button class="sub" class:open={isOpen(w.id)} aria-current={isOpen(w.id) ? 'true' : undefined} style:padding-left={`${26 + r.depth * 14}px`}
        onclick={() => openAgent(task.id, w.id)} title="{label(w)}{w.detail && w.detail !== w.label ? ` (${w.detail})` : ''}: {w.status}{w.current_tool && w.status === 'running' ? `, running ${w.current_tool}` : ''}">
        <span class="st st-{w.status}" aria-label={w.status}>{#if w.status === 'running'}<i></i>{:else if w.status === 'done'}✓{:else if w.status === 'failed'}✗{:else}■{/if}</span>
        <span class="lbl">{label(w)}</span>
        <span class="time">{elapsed(w)}</span>
      </button>
    </li>
  {/each}
</ul>

<style>
  .tree { list-style: none; margin: -4px 0 4px; padding: 0; position: relative; }
  .tree::before { content: ''; position: absolute; left: 18px; top: 0; bottom: 12px; width: 1px; background: var(--border); }
  .sub { display: flex; align-items: center; gap: 7px; width: 100%; height: 26px; padding-right: var(--sp-3); border: 0; border-radius: 0; background: transparent; color: var(--fg-dim); font-size: var(--fs-xs); text-align: left; cursor: pointer; position: relative; }
  .sub:hover { background: var(--ctl); color: var(--fg); }
  .sub.open { background: var(--bg-sel); color: var(--fg-title); }
  .sub.open::before { content: ''; position: absolute; left: 0; top: 0; bottom: 0; width: 3px; background: var(--accent); }
  .st { flex: none; width: 12px; display: inline-grid; place-items: center; font-size: 10px; color: var(--ok); }
  .st i { width: 6px; height: 6px; border-radius: 50%; background: var(--accent); animation: pulse 1.2s ease-in-out infinite; }
  .st-failed { color: var(--err); } .st-stopped { color: var(--fg-faint); }
  .lbl { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .time { flex: none; color: var(--fg-faint); font-variant-numeric: tabular-nums; }
  @keyframes pulse { 50% { opacity: 0.3; } }
  @media (prefers-reduced-motion: reduce) { .st i { animation: none; } }
</style>
