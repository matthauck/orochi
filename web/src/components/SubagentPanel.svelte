<script lang="ts">
  // The task's subagents beside the transcript: a tree of them (a subagent can start its own), and
  // the picked one's own conversation, read-only and live: its text, thinking and tool calls, as the
  // daemon records them from the stream (`subagent_text` and nested calls, docs/api.md).
  import { tick } from 'svelte';
  import { closeSubagents, stopActivity, store, subPanel } from '../lib/app.svelte';
  import { prettyJson, renderMarkdown, summarizeInput, toolLabel } from '../lib/format';
  import { editPreview } from '../lib/editpreview';
  import { defaultSubagent, subagentRows, subagentTimeline } from '../lib/subagents';
  import { subState, subStatusText } from '../lib/subwork';
  import { resultsById } from '../lib/transcriptblocks';
  import type { TaskView } from '../lib/types';

  let { task }: { task: TaskView } = $props();

  const entries = $derived(store.transcripts[task.id] ?? []);
  const results = $derived(resultsById(entries));
  const rows = $derived(subagentRows(entries));
  const stateOf = (id: string) => {
    const r = rows.find((x) => x.use.tool_use_id === id);
    return r ? subState(r.use, results.get(id) ?? null, task.activity) : null;
  };
  const picked = $derived(subPanel.id ?? defaultSubagent(rows, (id) => stateOf(id)?.status === 'running'));
  const row = $derived(rows.find((r) => r.use.tool_use_id === picked) ?? null);
  const st = $derived(row ? stateOf(row.use.tool_use_id) : null);
  const input = $derived((row?.use.input ?? {}) as Record<string, unknown>);
  const background = $derived(input.run_in_background === true);
  const items = $derived(picked ? subagentTimeline(entries, picked) : []);
  // The report is the subagent's last text. A foreground one's also comes back as its call's result
  // (framed and truncated): shown only when no text of its own was recorded (tasks from before
  // orochi kept it).
  const report = $derived.by(() => {
    if (!row || background || st?.status === 'running') return null;
    if (items.some((i) => i.kind === 'text' && !i.thinking)) return null;
    return results.get(row.use.tool_use_id) ?? null;
  });
  const anyRunning = $derived(rows.some((r) => stateOf(r.use.tool_use_id)?.status === 'running'));

  let nowMs = $state(Date.now());
  $effect(() => {
    if (!anyRunning) return;
    nowMs = Date.now();
    const t = setInterval(() => (nowMs = Date.now()), 1000);
    return () => clearInterval(t);
  });

  const title = (u: { input: unknown; name: string }) => {
    const i = (u.input ?? {}) as Record<string, unknown>;
    return (typeof i.description === 'string' && i.description) || (typeof i.subagent_type === 'string' && i.subagent_type) || u.name;
  };
  const type = (u: { input: unknown }) => {
    const t = ((u.input ?? {}) as Record<string, unknown>).subagent_type;
    return typeof t === 'string' ? t : '';
  };

  let open = $state<Record<number, boolean>>({});

  // Follow new output while the reader is at the bottom (or on picking another subagent).
  let scroller: HTMLElement | undefined = $state();
  let atBottom = true;
  const onScroll = () => {
    if (scroller) atBottom = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 40;
  };
  let lastPicked: string | null = null;
  $effect(() => {
    void items.length;
    const p = picked;
    const switched = p !== lastPicked;
    lastPicked = p;
    if (!switched && !atBottom) return;
    void tick().then(() => {
      if (scroller) scroller.scrollTop = scroller.scrollHeight;
      atBottom = true;
    });
  });

  const onKey = (e: KeyboardEvent) => {
    if (e.key === 'Escape') { e.stopPropagation(); closeSubagents(); }
  };
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<aside class="panel" aria-label="Subagents" onkeydown={onKey}>
  <header>
    <h2>Subagents</h2>
    <span class="count">{rows.length}</span>
    <button class="close" onclick={closeSubagents} title="Close (Esc)" aria-label="Close subagents">×</button>
  </header>

  {#if rows.length === 0}
    <p class="empty">No subagents in this task yet.</p>
  {:else}
    <ul class="tree" role="listbox" aria-label="Subagents">
      {#each rows as r (r.use.tool_use_id)}
        {@const s = stateOf(r.use.tool_use_id)}
        <li role="option" aria-selected={r.use.tool_use_id === picked}>
          <button class="node" class:on={r.use.tool_use_id === picked} style:padding-left={`${8 + r.depth * 14}px`} onclick={() => (subPanel.id = r.use.tool_use_id)} title={title(r.use)}>
            <span class="st st-{s?.status}">{#if s?.status === 'running'}<span class="spin"></span>{:else if s?.status === 'done'}✓{:else if s?.status === 'failed'}✗{:else}■{/if}</span>
            <span class="nt">{title(r.use)}</span>
            <span class="nd">{s ? subStatusText(s, nowMs) : ''}</span>
          </button>
        </li>
      {/each}
    </ul>

    {#if row && st}
      <div class="head">
        <div class="ht">
          <strong>{title(row.use)}</strong>
          {#if st.status === 'running'}
            <button class="stop" onclick={() => stopActivity(task.id, row.use.tool_use_id)} title="Stop this subagent">Stop</button>
          {/if}
        </div>
        <div class="hm">{[type(row.use), background ? 'in background' : '', subStatusText(st, nowMs), st.toolUses ? `${st.toolUses} tool${st.toolUses === 1 ? '' : 's'}` : '', st.status === 'running' ? st.currentTool : ''].filter(Boolean).join(' · ')}</div>
      </div>
      <div class="scroll" bind:this={scroller} onscroll={onScroll}>
        {#if typeof input.prompt === 'string'}
          <details class="prompt"><summary>Prompt</summary><div class="md">{@html renderMarkdown(input.prompt)}</div></details>
        {/if}
        {#each items as it (it.seq)}
          {#if it.kind === 'text'}
            {#if it.thinking}
              <details class="think"><summary>Thinking</summary><div class="tt">{it.text}</div></details>
            {:else}
              <div class="md say">{@html renderMarkdown(it.text)}</div>
            {/if}
          {:else}
            {@const ep = editPreview(it.use.name, it.use.input)}
            {@const nested = rows.some((r) => r.use.tool_use_id === it.use.tool_use_id)}
            <div class="call" class:err={it.result && !it.result.ok}>
              <button class="ch" onclick={() => (nested ? (subPanel.id = it.use.tool_use_id) : (open[it.seq] = !open[it.seq]))} aria-expanded={nested ? undefined : !!open[it.seq]}>
                <span class="caret">{nested ? '↳' : open[it.seq] ? '▾' : '▸'}</span>
                <span class="cn">{toolLabel(it.use.name)}</span>
                <span class="cs mono">{nested ? title(it.use) : summarizeInput(it.use.name, it.use.input)}</span>
                {#if ep}<span class="estat">{#if ep.added}<span class="add">+{ep.added}</span>{/if}{#if ep.removed}<span class="del">−{ep.removed}</span>{/if}</span>{/if}
                <span class="cst">{#if !it.result}<span class="spin"></span>{:else if it.result.ok}✓{:else}✗{/if}</span>
              </button>
              {#if open[it.seq] && !nested}
                <pre class="code">{prettyJson(it.use.input)}</pre>
                <pre class="code">{it.result ? it.result.summary : '(running…)'}</pre>
              {/if}
            </div>
          {/if}
        {:else}
          <p class="empty">{st.status === 'running' ? 'Nothing yet…' : 'Nothing recorded for this subagent.'}</p>
        {/each}
        {#if report}
          <div class="lbl">Report</div>
          <div class="md report">{@html renderMarkdown(report.summary)}</div>
        {/if}
      </div>
    {/if}
  {/if}
</aside>

<style>
  .panel {
    flex: none; width: min(520px, 45%); min-height: 0; display: flex; flex-direction: column;
    border-left: 1px solid var(--border); background: var(--bg-elev);
  }
  header { display: flex; align-items: center; gap: var(--sp-2); padding: var(--sp-2) var(--sp-3); border-bottom: 1px solid var(--border); }
  h2 { margin: 0; font-size: var(--fs-sm); font-weight: 650; }
  .count { font-size: var(--fs-xs); color: var(--fg-faint); font-variant-numeric: tabular-nums; }
  .close { margin-left: auto; width: 24px; height: 24px; padding: 0; border: 0; border-radius: var(--r); background: none; color: var(--fg-dim); font-size: 16px; line-height: 1; }
  .close:hover { background: var(--ctl); color: var(--fg); }
  .empty { margin: var(--sp-3); color: var(--fg-dim); font-size: var(--fs-sm); }

  .tree { list-style: none; margin: 0; padding: var(--sp-1) 0; max-height: 30%; overflow-y: auto; flex: none; border-bottom: 1px solid var(--border); }
  .node { display: flex; align-items: center; gap: var(--sp-2); width: 100%; border: 0; background: none; text-align: left; padding: 3px var(--sp-3); color: var(--fg); font-size: var(--fs-sm); border-radius: 0; }
  .node:hover { background: var(--ctl); }
  .node.on { background: var(--accent-soft); }
  .st { flex: none; width: 14px; text-align: center; font-size: var(--fs-xs); color: var(--ok); }
  .st-failed { color: var(--err); } .st-stopped { color: var(--fg-faint); }
  .nt { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .nd { flex: none; color: var(--fg-faint); font-size: var(--fs-xs); font-variant-numeric: tabular-nums; }

  .head { padding: var(--sp-2) var(--sp-3); border-bottom: 1px solid var(--border); }
  .ht { display: flex; align-items: center; gap: var(--sp-2); }
  .ht strong { flex: 1; min-width: 0; font-size: var(--fs-sm); overflow-wrap: anywhere; }
  .stop { flex: none; font-size: var(--fs-xs); padding: 1px 8px; }
  .stop:hover { color: var(--err); }
  .hm { color: var(--fg-dim); font-size: var(--fs-xs); margin-top: 2px; font-variant-numeric: tabular-nums; }

  .scroll { flex: 1; min-height: 0; overflow-y: auto; padding: var(--sp-2) var(--sp-3) var(--sp-4); }
  .prompt, .think { margin: var(--sp-1) 0 var(--sp-2); }
  .prompt summary, .think summary { cursor: pointer; font-size: var(--fs-xs); font-weight: 600; color: var(--fg-faint); }
  .prompt .md { margin-top: var(--sp-1); padding: var(--sp-2) var(--sp-3); background: var(--bg-sunk); border-radius: var(--r); font-size: var(--fs-sm); }
  .tt { white-space: pre-wrap; color: var(--fg-dim); font-size: var(--fs-sm); margin-top: var(--sp-1); }
  .say { margin: var(--sp-2) 0; }
  .md { font-family: var(--serif); font-size: var(--fs-md); line-height: var(--lh-read); overflow-wrap: anywhere; }
  .md :global(p) { margin: 0 0 0.6em; }
  .md :global(p:last-child) { margin-bottom: 0; }
  .md :global(code) { font-family: var(--mono); font-size: 0.84em; background: var(--ctl); padding: 0.1em 0.4em; border-radius: var(--r-sm); }
  .md :global(pre.code) { font-size: var(--fs-code); background: var(--bg-sunk); border-radius: var(--r); padding: var(--sp-2); overflow-x: auto; white-space: pre; }
  .md :global(ul), .md :global(ol) { margin: 0 0 0.6em; padding-left: 1.4em; }

  .call { margin: 2px 0; border-left: 2px solid var(--border); }
  .call.err { border-left-color: var(--err); }
  .ch { display: flex; align-items: center; gap: var(--sp-2); width: 100%; border: 0; background: none; text-align: left; padding: 1px var(--sp-2); color: var(--fg-dim); font-size: var(--fs-sm); border-radius: var(--r); }
  .ch:hover { background: var(--ctl); }
  .caret { width: 10px; color: var(--fg-faint); font-size: 10px; flex: none; }
  .cn { font-weight: 600; color: var(--fg-title); flex: none; }
  .cs { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-xs); }
  .cst { flex: none; color: var(--ok); font-size: var(--fs-xs); font-weight: 600; }
  .call.err .cst { color: var(--err); }
  .estat { flex: none; display: inline-flex; gap: 6px; font-size: var(--fs-xs); font-family: var(--mono); }
  .add { color: var(--ok); } .del { color: var(--err); }
  pre.code { margin: 2px 0 4px var(--sp-3); background: var(--bg-sunk); border-radius: var(--r); padding: var(--sp-2) var(--sp-3); white-space: pre-wrap; overflow-wrap: anywhere; max-height: 240px; overflow-y: auto; font-size: var(--fs-xs); line-height: 1.5; }
  .lbl { font-size: var(--fs-xs); font-weight: 600; color: var(--fg-faint); margin: var(--sp-3) 0 2px; }
  .spin { display: inline-block; width: 10px; height: 10px; border: 2px solid var(--border-strong); border-top-color: var(--accent); border-radius: 50%; animation: spin 0.8s linear infinite; vertical-align: middle; }
  @keyframes spin { to { transform: rotate(360deg); } }
  @media (prefers-reduced-motion: reduce) { .spin { animation: none; } }

  /* Phones: the panel covers the transcript. */
  @media (max-width: 800px) {
    .panel { position: absolute; inset: 0; width: auto; z-index: 5; border-left: 0; }
  }
</style>
