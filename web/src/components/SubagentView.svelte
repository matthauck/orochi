<script lang="ts">
  // One subagent's conversation in the pane (route `#/task/<id>/agent/<tool_use_id>`): a breadcrumb
  // back to its task (and to the subagents above it), its state with Stop, then its transcript,
  // read-only and live (Transcript with `agent`, built from the stream's `parent_tool_use_id` tags).
  import { closeAgent, navigate, openAgent, stopActivity, store, ui } from '../lib/app.svelte';
  import { subagentTitle, subagentUse } from '../lib/subagents';
  import { parentOf, subState, subStatusText } from '../lib/subwork';
  import { resultsById } from '../lib/transcriptblocks';
  import type { TaskView } from '../lib/types';
  import Transcript from './Transcript.svelte';

  let { task, agent }: { task: TaskView; agent: string } = $props();

  const all = $derived(store.transcripts[task.id]);
  const use = $derived(all ? subagentUse(all, agent) : null);
  const st = $derived(use ? subState(use, resultsById(all ?? []).get(agent) ?? null, task.activity) : null);
  const input = $derived((use?.input ?? {}) as Record<string, unknown>);
  /** The subagents that started this one, outermost first. */
  const above = $derived.by(() => {
    const out: { id: string; title: string }[] = [];
    let p = use ? parentOf(use) : null;
    for (let i = 0; p && all && i < 16; i++) {
      const u = subagentUse(all, p);
      if (!u) break;
      out.unshift({ id: p, title: subagentTitle(u) });
      p = parentOf(u);
    }
    return out;
  });

  let nowMs = $state(Date.now());
  $effect(() => {
    if (st?.status !== 'running') return;
    nowMs = Date.now();
    const t = setInterval(() => (nowMs = Date.now()), 1000);
    return () => clearInterval(t);
  });
  const meta = $derived(st ? [
    typeof input.subagent_type === 'string' ? input.subagent_type : '',
    input.run_in_background === true ? 'in background' : '',
    subStatusText(st, nowMs),
    st.toolUses ? `${st.toolUses} tool${st.toolUses === 1 ? '' : 's'}` : '',
    st.status === 'running' ? st.currentTool : '',
  ].filter(Boolean).join(' · ') : '');
</script>

<div class="sv">
  <div class="strip" class:focus={ui.focus === 'pane'}>
    <nav class="crumbs" aria-label="Subagent">
      <button class="crumb" onclick={() => navigate({ kind: 'task', id: task.id, tab: 'transcript' })} title="Back to the task (Esc goes up one level)">{task.title}</button>
      {#each above as a (a.id)}
        <span class="sep" aria-hidden="true">›</span>
        <button class="crumb" onclick={() => openAgent(task.id, a.id)} title={a.title}>{a.title}</button>
      {/each}
      <span class="sep" aria-hidden="true">›</span>
      <span class="here" title={use ? subagentTitle(use) : agent}>{use ? subagentTitle(use) : 'Subagent'}</span>
    </nav>
    {#if st}
      <div class="state">
        <span class="st st-{st.status}" aria-hidden="true">{#if st.status === 'running'}<span class="spin"></span>{:else if st.status === 'done'}✓{:else if st.status === 'failed'}✗{:else}■{/if}</span>
        <span class="meta">{meta}</span>
        {#if st.status === 'running'}
          <button class="sm stop" onclick={() => stopActivity(task.id, agent)} title="Stop this subagent">Stop</button>
        {/if}
      </div>
    {/if}
  </div>
  {#if !all}
    <div class="msg">Loading…</div>
  {:else if !use}
    <div class="msg">This subagent is not in the task's transcript. <button class="link" onclick={closeAgent}>Back to the task</button></div>
  {:else}
    {#key agent}<Transcript {task} {agent} />{/key}
  {/if}
</div>

<style>
  .sv { display: flex; flex-direction: column; flex: 1; min-height: 0; min-width: 0; }
  .strip { display: flex; align-items: center; flex-wrap: wrap; gap: 2px var(--sp-4); padding: var(--sp-2) var(--sp-4); border-bottom: 1px solid var(--border); background: var(--bg-elev); }
  .crumbs { display: flex; align-items: center; gap: 6px; min-width: 0; flex: 1 1 320px; font-size: var(--fs-sm); }
  .crumb { flex: 0 1 auto; min-width: 3ch; max-width: 32ch; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; border: 0; background: none; padding: 1px 4px; border-radius: var(--r-sm); color: var(--accent); cursor: pointer; }
  .crumb:hover { background: var(--ctl); }
  .sep { color: var(--fg-faint); flex: none; }
  .here { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 600; color: var(--fg-title); }
  .state { display: flex; align-items: center; gap: var(--sp-2); font-size: var(--fs-xs); color: var(--fg-dim); min-width: 0; }
  .meta { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .st { flex: none; width: 14px; text-align: center; color: var(--ok); }
  .st-failed { color: var(--err); } .st-stopped { color: var(--fg-faint); }
  .stop { flex: none; }
  .stop:hover { color: var(--err); }
  .msg { padding: var(--sp-6) var(--sp-4); text-align: center; color: var(--fg-faint); }
  .link { border: 0; background: none; padding: 0; color: var(--accent); cursor: pointer; text-decoration: underline; }
  .spin { display: inline-block; width: 10px; height: 10px; border: 2px solid var(--border-strong); border-top-color: var(--accent); border-radius: 50%; animation: spin 0.8s linear infinite; vertical-align: middle; }
  @keyframes spin { to { transform: rotate(360deg); } }
  @media (prefers-reduced-motion: reduce) { .spin { animation: none; } }
</style>
