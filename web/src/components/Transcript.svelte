<script lang="ts">
  import { tick } from 'svelte';
  import { decide, store, ui } from '../lib/app.svelte';
  import { clockTime, permText, prettyJson, renderMarkdown, summarizeInput } from '../lib/format';
  import type { TaskView, TranscriptEntry } from '../lib/types';
  import Composer from './Composer.svelte';

  let { task }: { task: TaskView } = $props();

  const entries = $derived(store.transcripts[task.id] ?? []);

  type Block =
    | { kind: 'entry'; e: TranscriptEntry }
    | { kind: 'tool'; use: Extract<TranscriptEntry, { type: 'tool_use' }>; result: Extract<TranscriptEntry, { type: 'tool_result' }> | null };

  const blocks = $derived.by(() => {
    const out: Block[] = [];
    const results = new Map<string, Extract<TranscriptEntry, { type: 'tool_result' }>>();
    for (const e of entries) if (e.type === 'tool_result') results.set(e.tool_use_id, e);
    const used = new Set<string>();
    for (const e of entries) {
      if (e.type === 'tool_use') {
        out.push({ kind: 'tool', use: e, result: results.get(e.tool_use_id) ?? null });
        used.add(e.tool_use_id);
      } else if (e.type === 'tool_result') {
        if (!used.has(e.tool_use_id)) out.push({ kind: 'entry', e }); // orphan result
      } else out.push({ kind: 'entry', e });
    }
    return out;
  });

  let open = $state<Record<number, boolean>>({});
  let scroller: HTMLElement | undefined = $state();
  let stick = true;

  function onScroll() {
    if (!scroller) return;
    stick = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 80;
  }
  // Follow the stream while the user is at the bottom.
  $effect(() => {
    entries.length;
    const last = entries[entries.length - 1];
    if (last && 'text' in last) last.text;
    if (stick) tick().then(() => scroller && (scroller.scrollTop = scroller.scrollHeight));
  });

  const pendingIds = $derived(new Set(Object.keys(store.permissions)));
  const firstPending = $derived(
    Object.values(store.permissions).filter((p) => p.task_id === task.id).sort((a, b) => (a.requested_at < b.requested_at ? -1 : 1))[0]?.id,
  );
</script>

<div class="wrap">
  <div class="scroll" data-scroll bind:this={scroller} onscroll={onScroll}>
    <div class="col">
      {#if entries.length === 0}<div class="empty">No messages yet.</div>{/if}
      {#each blocks as b (b.kind === 'tool' ? 'u' + b.use.seq : 'e' + b.e.seq)}
        {#if b.kind === 'tool'}
          {@const u = b.use}
          <div class="tool" class:err={b.result && !b.result.ok}>
            <button class="thead" onclick={() => (open[u.seq] = !open[u.seq])} aria-expanded={!!open[u.seq]}>
              <span class="caret">{open[u.seq] ? '▾' : '▸'}</span>
              <span class="tname">{u.name}</span>
              <span class="tsum mono">{summarizeInput(u.name, u.input)}</span>
              <span class="tstat">{#if !b.result}<span class="spin"></span>{:else if b.result.ok}✓{:else}✗{/if}</span>
            </button>
            {#if open[u.seq]}
              <div class="tbody">
                <div class="lbl">input</div>
                <pre class="code">{prettyJson(u.input)}</pre>
                <div class="lbl">output</div>
                <pre class="code">{b.result ? b.result.summary : '(running…)'}</pre>
              </div>
            {/if}
          </div>
        {:else}
          {@const e = b.e}
          {#if e.type === 'user_message'}
            <div class="user"><div class="bubble">{e.text}{#if e.queued}<span class="queued">queued steer</span>{/if}</div><time>{clockTime(e.ts)}</time></div>
          {:else if e.type === 'assistant_text'}
            <div class="asst">
              <div class="md">{@html renderMarkdown(e.text)}{#if e.partial}<span class="cursor">▍</span>{/if}</div>
            </div>
          {:else if e.type === 'permission_prompt'}
            {@const live = e.decision === null && pendingIds.has(e.permission_id) && !task.done_at}
            <div class="perm" class:live class:focus={live && e.permission_id === firstPending}>
              <div class="phead">
                <strong>{e.decision ? (e.decision === 'allow' ? 'Approved' : 'Denied') : 'Permission requested'}</strong>
                <span class="tname">{e.tool}</span>
              </div>
              <pre class="code">{permText(e.input)}</pre>
              {#if live}
                <div class="pbtns">
                  <button class="primary" onclick={() => decide(e.permission_id, 'allow')}>Approve <kbd>y</kbd></button>
                  <button class="danger" onclick={() => decide(e.permission_id, 'deny')}>Deny <kbd>x</kbd></button>
                  <button class="ghost" onclick={() => decide(e.permission_id, 'allow', true)} title="Allow this tool for the rest of the task">Always allow</button>
                </div>
              {/if}
            </div>
          {:else if e.type === 'system'}
            <div class="sys {e.level}">{e.text}</div>
          {:else if e.type === 'tool_result'}
            <pre class="code orphan">{e.summary}</pre>
          {/if}
        {/if}
      {/each}
    </div>
  </div>
  <Composer {task} />
</div>

<style>
  .wrap { display: flex; flex-direction: column; flex: 1; min-height: 0; }
  .scroll { flex: 1; overflow-y: auto; padding: 14px 16px 10px; }
  .col { max-width: 860px; margin: 0 auto; display: flex; flex-direction: column; gap: 10px; }
  .empty { color: var(--fg-faint); text-align: center; padding: 30px; }
  .user { align-self: flex-end; max-width: 85%; display: flex; flex-direction: column; align-items: flex-end; }
  .bubble { background: var(--bg-sel); border-radius: 10px 10px 2px 10px; padding: 6px 11px; white-space: pre-wrap; overflow-wrap: anywhere; }
  .queued { margin-left: 8px; font-size: 10.5px; color: var(--warn); }
  .user time { font-size: 10.5px; color: var(--fg-faint); margin-top: 2px; }
  .asst { max-width: 100%; }
  .md :global(p) { margin: 0 0 8px; overflow-wrap: anywhere; }
  .md :global(p.h) { font-weight: 650; }
  .md :global(ul) { margin: 0 0 8px; padding-left: 20px; }
  .md :global(code) { background: var(--bg-sunk); padding: 0 4px; border-radius: 3px; }
  .md :global(pre.code) { background: var(--bg-sunk); border: 1px solid var(--border); border-radius: 6px; padding: 8px 10px; overflow-x: auto; margin: 0 0 8px; }
  .md :global(pre.code code) { background: none; padding: 0; }
  .cursor { color: var(--accent); animation: blink 1s steps(2) infinite; }
  @keyframes blink { 50% { opacity: 0; } }

  .tool { border: 1px solid var(--border); border-radius: 6px; background: var(--bg-elev); }
  .tool.err { border-color: color-mix(in srgb, var(--err) 45%, var(--border)); }
  .thead { display: flex; align-items: center; gap: 8px; width: 100%; text-align: left; background: none; border: 0; padding: 4px 8px; color: var(--fg-dim); }
  .thead:hover { background: var(--bg-hover); }
  .caret { width: 10px; color: var(--fg-faint); }
  .tname { font-weight: 600; color: var(--fg); font-size: 12px; }
  .tsum { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--fg-dim); }
  .tstat { color: var(--ok); }
  .tool.err .tstat { color: var(--err); }
  .spin { display: inline-block; width: 9px; height: 9px; border: 2px solid var(--border-strong); border-top-color: var(--accent); border-radius: 50%; animation: spin 0.8s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  .tbody { border-top: 1px solid var(--border); padding: 6px 10px 8px; }
  .lbl { font-size: 10.5px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--fg-faint); margin: 4px 0 2px; }
  pre.code { margin: 0; background: var(--bg-sunk); border-radius: 5px; padding: 6px 9px; overflow-x: auto; white-space: pre-wrap; overflow-wrap: anywhere; max-height: 280px; overflow-y: auto; }

  .perm { border: 1px solid var(--border-strong); border-radius: 8px; padding: 8px 10px; background: var(--bg-elev); }
  .perm.live { border-color: var(--warn); background: color-mix(in srgb, var(--warn) 7%, var(--bg-elev)); }
  .perm.focus { box-shadow: 0 0 0 2px color-mix(in srgb, var(--warn) 35%, transparent); }
  .phead { display: flex; gap: 8px; align-items: baseline; margin-bottom: 4px; }
  .pbtns { display: flex; gap: 8px; margin-top: 8px; flex-wrap: wrap; }
  .pbtns kbd { margin-left: 4px; }
  .sys { font-size: 12px; color: var(--fg-faint); text-align: center; }
  .sys.warning { color: var(--warn); }
  .sys.error { color: var(--err); }
  @media (max-width: 800px) {
    .scroll { padding: 10px; }
    .pbtns button { flex: 1; padding: 10px; font-size: 14px; }
    .pbtns kbd { display: none; }
  }
</style>
