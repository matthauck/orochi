<script lang="ts">
  import { onDestroy, tick } from 'svelte';
  import { activityLabel, activityOf, thoughtLabel } from '../lib/activity';
  import { foregroundCalls, isInterruptedResult, nestedByParent, runningSubWork, subState, subStatusText, subTitle } from '../lib/subwork';
  import AttachmentImg from './AttachmentImg.svelte';
  import AttachmentFile from './AttachmentFile.svelte';
  import { isInlineImage } from '../lib/attachments';
  import { splitFences } from '../lib/usertext';
  import { emojiParts } from '../lib/emoji';
  import { displayParts, splitPasted } from '../lib/pastes';
  import { noticeLabel } from '../lib/drain';
  import { backgroundTask, decide, diffNav, forkTask, killShell, navigate, openClaudeLogin, rewindTask, sendShellToComposer, openAgent, setTab, stopActivity, store, ui } from '../lib/app.svelte';
  import { isPoint, isRewound, rewindSummary, rewindsOf, shownWithRewinds } from '../lib/rewind';
  import OverflowMenu, { type MenuItem } from './OverflowMenu.svelte';
  import { offerSignIn } from '../lib/claudeauth';
  import { can, capsOf } from '../lib/capabilities';
  import { sentShellCommand, shellFailed, shellStatusText } from '../lib/shell';
  import { clockTime, permText, prettyJson, renderMarkdown, summarizeInput, toolLabel } from '../lib/format';
  import type { TaskView } from '../lib/types';
  import Composer from './Composer.svelte';
  import LimitResumeBar from './LimitResumeBar.svelte';
  import BackgroundOutput from './BackgroundOutput.svelte';
  import { bgKey, lastLine } from '../lib/bgoutput';
  import QuestionCard from './QuestionCard.svelte';
  import { isQuestionTool } from '../lib/questions';
  import CommentChip from './CommentChip.svelte';
  import { startingLabel } from '../lib/prtasks';
  import { isCommentReplyTool, splitCommentRefs } from '../lib/comments';
  import ReportChip from './ReportChip.svelte';
  import { agentMessageBody, isMessageTaskTool, messageTaskInput, messageTaskTarget } from '../lib/agentmsg';
  import { chatterRuns, firstLine, fitsOneLine, runNames, runSummary, stoppedLabel, stoppedSubtasks, type ChatterKind, type ChatterRun } from '../lib/chatter';
  import { isSetStatusTool, statusCall, statusChip, type StatusChip } from '../lib/agentstatus';
  import { buildBlocks, resultsById, type Block } from '../lib/transcriptblocks';
  import { subagentEntries } from '../lib/subagents';
  import { statsText, turnEnds } from '../lib/turnlabel';
  import { WINDOW_STEP, transcriptCtl, windowStart } from '../lib/transcriptwindow';
  import { KIDS_SHOWN, editPreviews, subDigest, visibleKids, type EditPreview } from '../lib/editpreview';

  const replyInput = (input: unknown): { comment_id: string; body: string; resolve: boolean } => {
    const i = (input ?? {}) as Record<string, unknown>;
    return { comment_id: String(i.comment_id ?? ''), body: String(i.body ?? ''), resolve: i.resolve === true };
  };

  /**
   * `agent`: show one subagent's conversation instead (its Agent call's `tool_use_id`), read-only:
   * no composer, rewind, fork or turn links (`subagentEntries`).
   */
  let { task, agent = null }: { task: TaskView; agent?: string | null } = $props();

  const all = $derived(store.transcripts[task.id] ?? []);
  const entries = $derived(agent ? subagentEntries(all, agent) : all);

  const results = $derived(resultsById(entries));
  const nested = $derived(nestedByParent(entries));

  const blocks = $derived(buildBlocks(entries, results, task.activity));
  // Calls the user can move to the background (a Background button on each); only while the agent runs.
  const foreground = $derived(!agent && task.agent_state === 'running' ? new Set(foregroundCalls(all, task.activity)) : new Set<string>());

  // Rewound ranges are collapsed behind their `rewind` entry until opened (by that entry's seq).
  const rewinds = $derived(rewindsOf(entries));
  const caps = $derived(capsOf(task, ui.options));
  let rewindOpen = $state<Record<number, boolean>>({});

  const seqOf = (b: Block) => (b.kind === 'tool' ? b.use.seq : b.e.seq);
  const tsOf = (b: Block) => (b.kind === 'tool' ? b.use.ts : b.e.ts);
  /** The tasks a chatter block is from / to / about, for its run's summary. */
  function chatterNames(b: Block, k: ChatterKind): string[] {
    if (k === 'stopped') return b.kind === 'entry' && b.e.type === 'user_message' ? stoppedSubtasks(b.e.text).map((s) => s.title) : [];
    if (k === 'in') return b.kind === 'entry' && b.e.type === 'user_message' && b.e.from_task ? [store.tasks[b.e.from_task.task_id]?.title ?? b.e.from_task.title] : [];
    if (b.kind !== 'tool') return [];
    const m = messageTaskInput(b.use.input);
    const id = (b.result?.ok ? messageTaskTarget(b.result.summary) : null) ?? m.to;
    return [store.tasks[id]?.title ?? m.to];
  }
  // Bursts of agent messages and subtask-stopped notices fold into one line until opened.
  const runs = $derived(chatterRuns(blocks, chatterNames, (i, j) => isRewound(seqOf(blocks[i]), rewinds) === isRewound(seqOf(blocks[j]), rewinds)));
  /** The run each folded block belongs to, by block index. */
  const runOf = $derived.by(() => {
    const m = new Map<number, ChatterRun>();
    for (const r of runs.values()) for (let i = r.start; i <= r.end; i++) m.set(i, r);
    return m;
  });
  /** Runs the user opened, by their first block's seq. */
  let runOpen = $state<Record<number, boolean>>({});
  /** "Rewind / fork from before this message" for a message the conversation can go back to. */
  function pointMenu(seq: number): MenuItem[] {
    const canFork = can(task, 'fork', ui.options);
    const canRew = can(task, 'rewind', ui.options);
    const fork: MenuItem = { label: 'Fork from here', title: 'A new task that continues from before this message, with the files of that point', run: () => void forkTask(task.id, seq) };
    if (isRewound(seq, rewinds) || task.done_at || !canRew) return canFork ? [fork] : [];
    const busy = task.agent_state === 'running';
    const why = busy ? 'The agent is working: interrupt it first' : undefined;
    // A mobile client may not restore files, so it rewinds the conversation only.
    if (ui.whoami.scope === 'mobile') {
      return [{ label: 'Rewind the conversation', title: why ?? 'Go back to before this message. The message returns to the box', disabled: busy, run: () => void rewindTask(task.id, seq, 'conversation') }, ...(canFork ? [fork] : [])];
    }
    return [
      { label: 'Rewind here', title: why ?? 'Go back to before this message: the conversation and the files. The message returns to the box', disabled: busy, run: () => void rewindTask(task.id, seq, 'both') },
      { label: 'Rewind the conversation only', title: why ?? 'Go back to before this message, keeping the files as they are', disabled: busy, run: () => void rewindTask(task.id, seq, 'conversation') },
      { label: 'Restore the files only', title: why ?? 'Put the files back as they were before this message; the conversation goes on', disabled: busy, run: () => void rewindTask(task.id, seq, 'code') },
      ...(canFork ? [fork] : []),
    ];
  }

  // Where each turn ends (its snapshot time), for a "Turn N · 4 files +30 −5" link to that turn's diff.
  const turnList = $derived(agent ? [] : (store.turns[task.id] ?? []));
  const turnByN = $derived(new Map(turnList.map((t) => [t.n, t])));
  // Block times, kept non-decreasing (a held set_status chip is older than the text above it).
  const blockTimes = $derived.by(() => {
    let last = 0;
    return blocks.map((b) => {
      const t = Date.parse(b.kind === 'tool' ? (b.result?.ts ?? b.use.ts) : b.e.ts);
      last = Math.max(last, Number.isNaN(t) ? last : t);
      return new Date(last).toISOString();
    });
  });
  const turnEndsAt = $derived(turnEnds(blockTimes, turnList));
  function openTurnDiff(n: number) {
    ui.diff = { ...ui.diff, mode: 'turn', turn: n };
    setTab('diff');
  }

  // Live indicator: "Thinking…" / "Running <tool>…" with an elapsed counter, ticking once a second.
  // A subagent's own state shows in the strip above it (TaskPane), not as the task's activity line.
  const activity = $derived(agent ? ({ kind: 'none' } as const) : activityOf(task.agent_state, entries, task.activity));
  // Sub-work blocks show an elapsed time too, so keep ticking while any is running.
  const subRunning = $derived(runningSubWork(task.activity).length > 0 || blocks.some((b) => b.kind === 'tool' && b.sub && !b.result));
  let nowMs = $state(Date.now());
  let timer: ReturnType<typeof setInterval> | undefined;
  $effect(() => {
    if (activity.kind === 'none' && !subRunning) return;
    nowMs = Date.now();
    timer = setInterval(() => (nowMs = Date.now()), 1000);
    return () => clearInterval(timer);
  });
  onDestroy(() => clearInterval(timer));

  let open = $state<Record<number, boolean>>({});
  /** Thoughts with text start open; the ones the user folded, by transcript seq. */
  let thoughtFolded = $state<Record<number, boolean>>({});
  /** `!` shell runs the user collapsed (they start expanded), by transcript seq. */
  let shellShut = $state<Record<number, boolean>>({});
  const lineCount = (s: string) => s.replace(/\n$/, '').split('\n').length;
  /** Subagents whose every call is listed (by the Agent call's seq); others show the last few. */
  let allKids = $state<Record<number, boolean>>({});
  /** The markdown plan of an ExitPlanMode approval, else null. */
  const planOf = (tool: string, input: unknown): string | null =>
    tool === 'ExitPlanMode' && input && typeof input === 'object' && typeof (input as Record<string, unknown>).plan === 'string'
      ? ((input as Record<string, unknown>).plan as string)
      : null;
  /** User messages longer than this many lines are clamped until expanded (by seq). */
  const LONG_USER_LINES = 24;
  let expanded = $state<Record<number, boolean>>({});
  /** Agent messages the user opened (one line by default), by seq. */
  let amOpen = $state<Record<number, boolean>>({});
  /** orochi's own messages to the agent the user opened (one line by default), by seq. */
  let noticeOpen = $state<Record<number, boolean>>({});
  /** Pasted blocks opened by the user, by `seq:index`. */
  let pasteOpen = $state<Record<string, boolean>>({});
  /** Lines of the typed (not pasted) parts: what decides whether a message is clamped. */
  const typedLines = (parts: ReturnType<typeof splitPasted>) => parts.filter((p) => !p.pasted).reduce((n, p) => n + p.text.split('\n').length, 0);
  let scroller: HTMLElement | undefined = $state();
  let stick = true;

  // Only the newest blocks are drawn (transcriptwindow.ts). Find searches the DOM, so it draws them all.
  let firstDrawn: number | null = null;
  let redraw = $state(0);
  const finding = $derived(diffNav.find.open && !!diffNav.find.query.trim());
  const start = $derived.by(() => {
    void redraw;
    // Until the first entries arrive there is nothing to place the window by.
    if (!blocks.length) return 0;
    firstDrawn = finding ? 0 : windowStart(firstDrawn, blocks.length, stick);
    // A folded run is drawn at its first block: never start inside one.
    return runOf.get(firstDrawn)?.start ?? firstDrawn;
  });
  const drawn = $derived(start ? blocks.slice(start) : blocks);
  let col: HTMLElement | undefined = $state();
  let growing = false;
  /** Draw from block `to` on, keeping what is on screen where it is. */
  async function drawFrom(to: number) {
    if (growing || start === 0) return;
    growing = true;
    stick = false;
    const anchor = col?.querySelector('.earlier')?.nextElementSibling;
    const before = anchor?.getBoundingClientRect().top ?? 0;
    firstDrawn = Math.max(0, to);
    redraw++;
    await tick();
    if (scroller && anchor?.isConnected) {
      scroller.scrollTop += anchor.getBoundingClientRect().top - before;
      lastTop = scroller.scrollTop;
    }
    growing = false;
  }
  const showEarlier = () => drawFrom(start - WINDOW_STEP);
  $effect(() => {
    const showAll = () => drawFrom(0);
    transcriptCtl.showAll = showAll;
    return () => { if (transcriptCtl.showAll === showAll) transcriptCtl.showAll = null; };
  });

  // Follow only while the user stays at the bottom: any scroll up releases it at once (no
  // 80px slack that yanks you back on the next streamed chunk); reaching the bottom re-arms it.
  let lastTop = 0;
  function onScroll() {
    if (!scroller) return;
    const top = scroller.scrollTop;
    const gap = scroller.scrollHeight - top - scroller.clientHeight;
    if (top < lastTop - 1) stick = gap < 4;
    else if (gap < 24) stick = true;
    lastTop = top;
    if (!stick && start > 0 && top < scroller.clientHeight) void showEarlier();
  }
  function release(e: WheelEvent) {
    if (e.deltaY < 0) stick = false;
  }
  // Follow the stream while the user is at the bottom.
  $effect(() => {
    entries.length;
    start;
    activity.kind;
    const last = entries[entries.length - 1];
    if (last && 'text' in last) last.text;
    if (stick) tick().then(() => {
      if (!scroller || !stick) return;
      scroller.scrollTop = scroller.scrollHeight;
      lastTop = scroller.scrollTop;
    });
  });

  /** Why Codex asks to write (its approval carries a reason). */
  const reasonOf = (input: unknown): string | null => {
    const r = input && typeof input === 'object' ? (input as Record<string, unknown>).reason : null;
    return typeof r === 'string' && r ? r : null;
  };
  const pendingIds = $derived(new Set(Object.keys(store.permissions)));
  const firstPending = $derived(
    Object.values(store.permissions).filter((p) => p.task_id === task.id).sort((a, b) => (a.requested_at < b.requested_at ? -1 : 1))[0]?.id,
  );
</script>

{#snippet editDiffs(ps: EditPreview[], result: string | null)}
  {#each ps as p, i}{@render editDiff(p, i === ps.length - 1 ? result : null)}{/each}
{/snippet}

{#snippet editDiff(p: EditPreview, result: string | null)}
  <div class="ediff">
    <div class="efile"><span class="mono" title={p.file}>{p.file}{#if p.movedTo} → {p.movedTo}{/if}</span><span class="estat">{#if p.added}<span class="add">+{p.added}</span>{/if}{#if p.removed}<span class="del">−{p.removed}</span>{/if}{#if p.kind === 'write'}<span class="dim">whole file</span>{:else if p.kind === 'add'}<span class="dim">new file</span>{:else if p.kind === 'delete'}<span class="dim">deleted</span>{/if}</span></div>
    <pre class="ecode">{#each p.hunks as h, hi}{#if hi > 0}<span class="esep">⋯</span>{'\n'}{/if}{#each h.del as l}<span class="del">-{l}</span>{'\n'}{/each}{#each h.add as l}<span class="add">+{l}</span>{'\n'}{/each}{/each}</pre>
    {#if result !== null}<div class="eres small dim">{result}</div>{/if}
  </div>
{/snippet}

{#snippet taskLink(id: string | null, fallback: string)}
  {@const t = id ? store.tasks[id] : undefined}
  {#if id}<button type="button" class="tasklink" onclick={() => navigate({ kind: 'task', id, tab: 'transcript' })} title="Open this task">{t?.title ?? fallback}</button>{:else}<span class="mono">{fallback}</span>{/if}
{/snippet}

{#snippet agentMsg(key: number, dir: 'in' | 'out', id: string | null, fallback: string, body: string, ts: string, failed: string | null, pending: boolean, untrusted: boolean)}
  <!-- One line by default (who, and the message's first line); opened, the whole message. -->
  {@const whole = fitsOneLine(body)}
  {@const shut = !whole && !amOpen[key]}
  <div class="amsg {dir}" class:err={failed !== null} class:run={pending} class:shut={shut || whole}>
    <div class="amhead">
      {#if whole}<span class="amfold" aria-hidden="true"></span>{:else}<button type="button" class="amfold" aria-expanded={!shut} onclick={() => (amOpen[key] = !amOpen[key])} title={shut ? 'Show the whole message' : 'Fold the message'}>{shut ? '▸' : '▾'}</button>{/if}
      <span class="amdir" aria-hidden="true">{dir === 'in' ? '↘' : '↗'}</span>
      <span>{dir === 'in' ? 'From' : 'To'}</span> {@render taskLink(id, fallback)}
      {#if untrusted}<span class="rtag bad" title="The sender is an untrusted task: this is not your direction to the agent">untrusted</span>{/if}
      {#if failed !== null}<span class="rtag bad" title={failed}>not sent</span>{:else if pending}<span class="dim">sending…</span>{/if}
      {#if shut}<button type="button" class="ampre" onclick={() => (amOpen[key] = true)} title="Show the whole message">{firstLine(body)}</button>{:else if whole}<span class="ampre md amline">{@html renderMarkdown(body.trim())}</span>{:else}<span class="amgap"></span>{/if}
      <time>{clockTime(ts)}</time>
    </div>
    {#if !shut && !whole}<div class="md ambody">{@html renderMarkdown(body)}</div>{/if}
  </div>
{/snippet}

{#snippet runHead(r: ChatterRun, opened: boolean)}
  {@const k = seqOf(blocks[r.start])}
  {@const t0 = clockTime(tsOf(blocks[r.start]))}
  {@const t1 = clockTime(tsOf(blocks[r.end]))}
  <button type="button" class="chatter" class:opened aria-expanded={opened} onclick={() => (runOpen[k] = !runOpen[k])} title={opened ? 'Fold these into one line' : 'Show each one'}>
    <span class="caret" aria-hidden="true">{opened ? '▾' : '▸'}</span>
    <span class="csum">{runSummary(r)}</span>
    {#if r.names.length}<span class="cnames">{runNames(r.names)}</span>{/if}
    <time>{t0 === t1 ? t0 : `${t0}–${t1}`}</time>
  </button>
{/snippet}

{#snippet statusLine(s: StatusChip, failed: string | null)}
  <div class="setstatus st-{s.status}" class:err={failed !== null} title={failed ?? (s.reason ? `${s.label}: ${s.reason}` : s.label)}>
    <i></i><span class="slabel">{s.label || 'status'}</span>{#if s.reason}<span class="sreason">{s.reason}</span>{/if}{#if failed !== null}<span class="sbad">failed</span>{/if}
  </div>
{/snippet}
{#snippet userText(text: string)}{#each splitFences(text) as seg}{#if seg.kind === 'code'}<pre class="ucode" data-lang={seg.lang || undefined}><code>{seg.code}</code></pre>{:else}{#each splitCommentRefs(seg.text) as part}{#if 'ref' in part}<CommentChip taskId={task.id} id={part.ref} />{:else if 'item' in part}<ReportChip taskId={task.id} id={part.item} />{:else}{#each emojiParts(part.text) as ep}{#if 'img' in ep}<img class="emoji-img" src={ep.img} alt={`:${ep.name}:`} title={`:${ep.name}:`} />{:else}{ep.text}{/if}{/each}{/if}{/each}{/if}{/each}{/snippet}

{#snippet blockView(b: Block, bi: number)}
  {#if b.kind === 'tool' && b.sub}
    {@const u = b.use}
    {@const st = subState(u, b.result, task.activity)}
    {@const kids = nested.get(u.tool_use_id) ?? []}
    {@const inp = (u.input ?? {}) as Record<string, unknown>}
    {@const dig = b.sub === 'subagent' ? subDigest(kids, results) : null}
    {@const vis = visibleKids(kids, !!allKids[u.seq])}
    <div class="tool subw" class:err={st.status === 'failed'} class:run={st.status === 'running'} class:chain={blocks[bi - 1]?.kind === 'tool'}
      data-subwork={st.status} data-kind={b.sub} data-tool-use={u.tool_use_id}>
      <button class="thead" onclick={() => (open[u.seq] = !open[u.seq])} aria-expanded={!!open[u.seq]}>
        <span class="caret">{open[u.seq] ? '▾' : '▸'}</span>
        <span class="tname" title={b.sub === 'background' && typeof inp.command === 'string' ? inp.command : undefined}>{subTitle(b.sub, u.name, u.input)}</span>
        <span class="tsum">{[subStatusText(st, nowMs), b.sub === 'subagent' && kids.length ? `${kids.length} tool${kids.length === 1 ? '' : 's'}` : '', dig?.files.length ? `${dig.files.length} file${dig.files.length === 1 ? '' : 's'} changed` : '', st.status === 'running' ? st.currentTool : '', b.sub === 'background' && st.status === 'running' ? lastLine(store.bgOutput[bgKey(task.id, u.tool_use_id)]) : ''].filter(Boolean).join(' · ')}</span>
        <span class="tstat">{#if st.status === 'running'}<span class="spin"></span>{:else if st.status === 'done'}✓{:else if st.status === 'failed'}✗ failed{:else}■ stopped{/if}</span>
      </button>
      {#if b.sub === 'subagent'}
        <button class="openbtn" class:shift={st.status === 'running'} onclick={() => openAgent(task.id, u.tool_use_id)} title="Open this subagent's conversation" aria-label="Open this subagent's conversation"><svg viewBox="0 0 16 16" aria-hidden="true"><path d="M6 3.5h-2.5v9h9v-2.5M9 3.5h3.5v3.5M12.5 3.5 7.5 8.5" /></svg></button>
      {/if}
      {#if foreground.has(u.tool_use_id) && caps.background}
        <button class="bgbtn" class:shift={b.sub === 'subagent'} onclick={() => backgroundTask(task.id, u.tool_use_id)} title="Move to the background (⌃B ⌃B): the agent goes on and is told when it ends">bg</button>
      {/if}
      {#if st.status === 'running' && caps.stop_task}
        <button class="stopbtn" onclick={() => stopActivity(task.id, u.tool_use_id)} title="Stop this {b.sub === 'subagent' ? 'subagent' : 'background job'}" aria-label="Stop this {b.sub === 'subagent' ? 'subagent' : 'background job'}">×</button>
      {/if}
      {#if open[u.seq]}
        <div class="tbody">
          {#if b.sub === 'subagent'}
            {#if typeof inp.subagent_type === 'string'}<div class="lbl">Type</div><div class="mono small">{inp.subagent_type}{#if inp.run_in_background === true} · in background{/if}</div>{/if}
            {#if typeof inp.prompt === 'string'}
              <details class="prompt"><summary class="lbl">Prompt</summary><pre class="code">{inp.prompt}</pre></details>
            {/if}
            {#if st.status !== 'running' || !b.result}
              <div class="lbl">Report</div>
              {#if st.status === 'running'}<div class="small dim">{inp.run_in_background === true && b.result ? 'running in the background…' : 'running…'}</div>
              {:else if b.result}<div class="md report">{@html renderMarkdown(b.result.summary)}</div>
              {:else}<div class="small dim">none</div>{/if}
            {/if}
            {#if dig && dig.files.length}
              <div class="lbl">Files changed ({dig.files.length})</div>
              <ul class="files">
                {#each dig.files as f (f.path)}
                  <li class:err={f.failed}><span class="mono" title={f.path}>{f.short}</span><span class="estat">{#if f.added}<span class="add">+{f.added}</span>{/if}{#if f.removed}<span class="del">−{f.removed}</span>{/if}{#if f.edits > 1}<span class="dim">{f.edits} edits</span>{/if}{#if f.failed}<span class="bad">failed edit</span>{/if}</span></li>
                {/each}
              </ul>
            {/if}
            <div class="lbl">Tool calls{kids.length ? ` (${kids.length})` : ''}{#if dig?.other.length}<span class="dim"> · {dig.other.join(' · ')}</span>{/if}</div>
            {#if kids.length === 0}<div class="small dim">{st.status === 'running' ? 'none yet…' : 'none'}</div>{/if}
            {#if vis.hidden}
              <button class="morekids" onclick={() => (allKids[u.seq] = true)}>Show {vis.hidden} earlier call{vis.hidden === 1 ? '' : 's'}</button>
            {/if}
            {#each vis.shown as k (k.seq)}
              {@const kr = results.get(k.tool_use_id)}
              {@const eps = editPreviews(k.name, k.input)}
              <div class="kid" class:err={kr && !kr.ok}>
                <button class="thead" onclick={() => (open[k.seq] = !open[k.seq])} aria-expanded={!!open[k.seq]}>
                  <span class="caret">{open[k.seq] ? '▾' : '▸'}</span>
                  <span class="tname">{toolLabel(k.name)}</span>
                  <span class="tsum mono">{summarizeInput(k.name, k.input)}</span>
                  {#if eps.length}{@const added = eps.reduce((n, x) => n + x.added, 0)}{@const removed = eps.reduce((n, x) => n + x.removed, 0)}<span class="estat">{#if added}<span class="add">+{added}</span>{/if}{#if removed}<span class="del">−{removed}</span>{/if}</span>{/if}
                  <span class="tstat">{#if !kr}<span class="spin"></span>{:else if kr.ok}✓{:else}✗{/if}</span>
                </button>
                {#if open[k.seq]}
                  <div class="tbody">
                    {#if eps.length}{@render editDiffs(eps, kr && !kr.ok ? kr.summary : null)}
                    {:else}<pre class="code">{prettyJson(k.input)}</pre><pre class="code">{kr ? kr.summary : '(running…)'}</pre>{/if}
                  </div>
                {/if}
              </div>
            {/each}
            {#if allKids[u.seq] && kids.length > KIDS_SHOWN}
              <button class="morekids" onclick={() => (allKids[u.seq] = false)}>Show only the latest calls</button>
            {/if}
          {:else}
            <div class="lbl">Command</div>
            <pre class="code">{typeof inp.command === 'string' ? inp.command : prettyJson(u.input)}</pre>
            {#if typeof inp.description === 'string'}<div class="small dim">{inp.description}</div>{/if}
            <BackgroundOutput taskId={task.id} id={u.tool_use_id} running={st.status === 'running'} />
          {/if}
        </div>
      {/if}
    </div>
  {:else if b.kind === 'tool' && isCommentReplyTool(b.use.name)}
    {@const r = replyInput(b.use.input)}
    <div class="creply" class:err={b.result && !b.result.ok} class:run={!b.result} class:chain={blocks[bi - 1]?.kind === 'tool'} data-comment-reply={r.comment_id}>
      <div class="chead">
        <span>Replied to</span> <CommentChip taskId={task.id} id={r.comment_id} />
        {#if r.resolve}<span class="rtag">resolved</span>{/if}
        {#if b.result && !b.result.ok}<span class="rtag bad" title={b.result.summary}>failed</span>{/if}
      </div>
      <div class="cbody">{r.body}</div>
    </div>
  {:else if b.kind === 'tool' && isMessageTaskTool(b.use.name)}
    {@const m = messageTaskInput(b.use.input)}
    {@const failed = b.result && !b.result.ok ? b.result.summary : null}
    {@const to = b.result?.ok ? messageTaskTarget(b.result.summary) : null}
    {@render agentMsg(b.use.seq, 'out',to ?? (store.tasks[m.to] ? m.to : null), m.to || 'another task', m.message, b.use.ts, failed, !b.result, false)}
  {:else if b.kind === 'tool' && isSetStatusTool(b.use.name)}
    {@render statusLine(statusCall(b.use.input), b.result && !b.result.ok ? b.result.summary : null)}
  {:else if b.kind === 'tool'}
    {@const u = b.use}
    <div class="tool" class:err={b.result && !b.result.ok && !isInterruptedResult(b.result)} class:run={!b.result} class:chain={blocks[bi - 1]?.kind === 'tool'} class:fg={foreground.has(u.tool_use_id)}>
      <button class="thead" onclick={() => (open[u.seq] = !open[u.seq])} aria-expanded={!!open[u.seq]}>
        <span class="caret">{open[u.seq] ? '▾' : '▸'}</span>
        <span class="tname">{toolLabel(u.name)}</span>
        <span class="tsum mono">{summarizeInput(u.name, u.input)}</span>
        <span class="tstat">{#if !b.result}<span class="spin"></span>{:else if b.result.ok}✓{:else if isInterruptedResult(b.result)}■ interrupted{:else}✗ failed{/if}</span>
      </button>
      {#if foreground.has(u.tool_use_id) && caps.background}
        <button class="bgbtn" onclick={() => backgroundTask(task.id, u.tool_use_id)} title="Move to the background (⌃B ⌃B): the agent goes on and is told when it ends">bg</button>
      {/if}
      {#if open[u.seq]}
        {@const eps = editPreviews(u.name, u.input)}
        <div class="tbody">
          {#if eps.length}
            {@render editDiffs(eps, b.result && !b.result.ok ? b.result.summary : null)}
          {:else}
            <div class="lbl">Input</div>
            <pre class="code">{prettyJson(u.input)}</pre>
            <div class="lbl">Output</div>
            <pre class="code">{b.result ? b.result.summary : '(running…)'}</pre>
          {/if}
        </div>
      {/if}
    </div>
  {:else}
    {@const e = b.e}
    {#if e.type === 'user_message' && e.notice && !e.withdrawn}
      <div class="notice">
        <button type="button" class="nhead" aria-expanded={!!noticeOpen[e.seq]} onclick={() => (noticeOpen[e.seq] = !noticeOpen[e.seq])} title={noticeOpen[e.seq] ? 'Hide the message' : 'Show the message orochi sent the agent'}><span class="caret" aria-hidden="true">{noticeOpen[e.seq] ? '▾' : '▸'}</span> ↻ {e.notice === 'subtask_stopped' ? stoppedLabel(e.text, noticeLabel(e.notice)) : noticeLabel(e.notice)} · <time>{clockTime(e.ts)}</time></button>
        {#if noticeOpen[e.seq]}<div class="ntext">{e.text}</div>{/if}
      </div>
    {:else if e.type === 'user_message' && e.from_task && !e.withdrawn}
      {@render agentMsg(e.seq, 'in',e.from_task.task_id, e.from_task.title, agentMessageBody(e.text), e.ts, null, false, e.from_task.untrusted ?? false)}
    {:else if e.type === 'user_message'}
      {@const parts = displayParts(e.text, e.pasted)}
      {@const long = typedLines(parts) > LONG_USER_LINES}
      <div class="user" class:withdrawn={e.withdrawn}>
        <div class="bubble" class:clamped={long && !expanded[e.seq]}>{#each parts as p, i}{#if p.pasted}{@const k = `${e.seq}:${i}`}<span class="paste" class:open={pasteOpen[k]}><button type="button" class="pasteTag" aria-expanded={!!pasteOpen[k]} onclick={() => (pasteOpen[k] = !pasteOpen[k])} title={pasteOpen[k] ? 'Collapse the pasted text' : 'Show the pasted text'}><span class="caret" aria-hidden="true">▸</span>{#if sentShellCommand(p.text) !== null}Shell output · <span class="mono">$ {sentShellCommand(p.text)}</span>{:else}Pasted text · {p.lines + 1} {p.lines ? 'lines' : 'line'}{/if}</button>{#if pasteOpen[k]}<span class="pasteBody">{@render userText(p.text)}</span>{/if}</span>{:else}{@render userText(p.text)}{/if}{/each}{#if long}<button type="button" class="more" onclick={() => (expanded[e.seq] = !expanded[e.seq])}>{expanded[e.seq] ? 'Show less' : `Show all ${typedLines(parts)} lines`}</button>{/if}{#if e.attachments?.length}<div class="atts">{#each e.attachments as a (a.id)}{#if isInlineImage(a.media_type)}<AttachmentImg taskId={task.id} att={a} />{:else}<AttachmentFile taskId={task.id} att={a} />{/if}{/each}</div>{/if}</div>
        <div class="umeta">
          {#if e.withdrawn}<span class="wd">withdrawn: back in your message box</span>
          {:else if e.steered}<span class="steered" title="Sent while the agent was working">sent mid-turn</span>
          {/if}
          <time>{clockTime(e.ts)}</time>
          {#if !agent && isPoint(e) && (caps.rewind || caps.fork)}<span class="pmenu"><OverflowMenu items={pointMenu(e.seq)} label="Rewind or fork from before this message" /></span>{/if}
        </div>
      </div>
    {:else if e.type === 'rewind'}
      {@const shown = !!rewindOpen[e.seq]}
      <div class="rwbar" class:open={shown}>
        <button type="button" class="ghost" aria-expanded={shown} onclick={() => (rewindOpen[e.seq] = !shown)} title={shown ? 'Hide the rewound part' : "Show the rewound part (no longer part of the agent's conversation; its messages can be forked from)"}>
          <span class="caret" aria-hidden="true">{shown ? '▴' : '▸'}</span> ↶ {rewindSummary(e, entries)}{#if shown}<span class="dim"> · above, not part of the conversation</span>{/if}
        </button>
      </div>
    {:else if e.type === 'assistant_text'}
      <div class="asst">
        <div class="md">{@html renderMarkdown(e.text)}{#if e.partial}<span class="cursor">▍</span>{/if}</div>
        {#if !e.partial}<div class="ameta"><time>{clockTime(e.ts)}</time></div>{/if}
      </div>
    {:else if e.type === 'agent_status'}
      {@render statusLine(statusChip(e.status, e.reason), null)}
    {:else if e.type === 'thinking'}
      <div class="think">
        {#if e.text.trim()}
          <button class="thead" onclick={() => (thoughtFolded[e.seq] = !thoughtFolded[e.seq])} aria-expanded={!thoughtFolded[e.seq]} title={thoughtFolded[e.seq] ? 'Show what the agent thought' : 'Fold this thought'}>
            <span class="caret">{thoughtFolded[e.seq] ? '▸' : '▾'}</span>
            <span class="tlabel">{thoughtLabel(e)}</span>
          </button>
          {#if !thoughtFolded[e.seq]}<div class="ttext">{e.text}</div>{/if}
        {:else if !e.partial}
          <div class="thead static"><span class="caret"></span><span class="tlabel">{thoughtLabel(e)}</span></div>
        {/if}
      </div>
    {:else if e.type === 'permission_prompt'}
      {@const live = e.decision === null && pendingIds.has(e.permission_id) && !task.done_at}
      {#if isQuestionTool(e.tool)}
        <QuestionCard permissionId={e.permission_id} input={e.input} decision={e.decision} {live} focus={live && e.permission_id === firstPending} />
      {:else}
      {@const plan = planOf(e.tool, e.input)}
      <div class="perm" class:live class:plan={plan !== null} class:focus={live && e.permission_id === firstPending}>
        <div class="phead">
          {#if e.tool === 'EnterPlanMode'}
            <strong>{e.decision ? (e.decision === 'allow' ? 'Switched to planning' : 'Asked to go ahead without a plan') : 'The agent wants to plan first'}</strong>
          {:else if plan !== null}
            <strong>{e.decision ? (e.decision === 'allow' ? 'Plan approved' : 'Plan sent back') : 'Plan ready for review'}</strong>
          {:else}
            <strong>{e.decision ? (e.decision === 'allow' ? 'Approved' : 'Denied') : 'Permission requested'}</strong>
            <span class="tname mono">{e.tool}</span>
          {/if}
        </div>
        {#if e.tool === 'EnterPlanMode'}
          {#if live}<p class="pnote">It explores and writes a plan for you to approve before changing anything.</p>{/if}
        {:else if plan !== null}
          <div class="md planbody">{@html renderMarkdown(plan)}</div>
        {:else}
          {@const eps = editPreviews(e.tool, e.input)}
          {#if eps.length}
            {@render editDiffs(eps, null)}
            {#if reasonOf(e.input)}<div class="small dim">{reasonOf(e.input)}</div>{/if}
          {:else}
            <pre class="code">{permText(e.input)}</pre>
          {/if}
        {/if}
        {#if live && ui.whoami.scope === 'mobile'}
          <p class="pnote">Approve on a desktop client.</p>
        {:else if live}
          <div class="pbtns">
            {#if e.tool === 'EnterPlanMode'}
              <button class="primary" onclick={() => decide(e.permission_id, 'allow')}>Plan first <kbd>y</kbd></button>
              <button class="ghost" onclick={() => decide(e.permission_id, 'deny')} title="Decline: the agent carries on without plan mode">Just do it <kbd>x</kbd></button>
            {:else if plan !== null}
              <button class="primary" onclick={() => decide(e.permission_id, 'allow')} title="The agent leaves plan mode and starts on it">Approve plan <kbd>y</kbd></button>
              <button class="ghost" onclick={() => decide(e.permission_id, 'deny')} title="The agent stays in plan mode; send a message saying what to change">Keep planning <kbd>x</kbd></button>
            {:else}
              <button class="primary" onclick={() => decide(e.permission_id, 'allow')}>Approve <kbd>y</kbd></button>
              <button class="danger" onclick={() => decide(e.permission_id, 'deny')}>Deny <kbd>x</kbd></button>
            {/if}
          </div>
        {/if}
      </div>
      {/if}
    {:else if e.type === 'system'}
      {#if e.level === 'error' || e.level === 'warning'}
        <div class="callout {e.level}" role={e.level === 'error' ? 'alert' : undefined}>
          <span class="cicon" aria-hidden="true">{e.level === 'error' ? '!' : '▲'}</span>
          <div>
            <strong>{e.level === 'error' ? 'Error' : 'Warning'}</strong><div class="ctext">{e.text}</div>
            {#if offerSignIn(e.text, store.claudeAuth)}
              <div class="cacts">
                <button class="primary" onclick={openClaudeLogin}>Sign in to Claude</button>
                <span class="small dim">Renews the host's login from here. Then send the agent a message to go on.</span>
              </div>
            {/if}
          </div>
        </div>
      {:else}
        <div class="sys">{e.text}</div>
      {/if}
    {:else if e.type === 'tool_result'}
      <pre class="code orphan">{e.summary}</pre>
    {:else if e.type === 'shell_run'}
      {@const live = e.status === 'running'}
      {@const shut = !!shellShut[e.seq] && !!e.output}
      <div class="shellrun" class:live class:bad={shellFailed(e)} class:shut data-shell-run={e.run_id}>
        <div class="shhead">
          {#if e.output}
            <button type="button" class="shfold" onclick={() => (shellShut[e.seq] = !shellShut[e.seq])} aria-expanded={!shut} title={shut ? 'Show the output' : 'Hide the output'}>{shut ? '▸' : '▾'}</button>
          {/if}
          <span class="shprompt" aria-hidden="true">$</span>
          <span class="shcmd mono" title={`Ran in ${e.cwd}`}>{e.command}</span>
          <span class="shstat">{#if live}<span class="spin" aria-hidden="true"></span> running{:else}{shellStatusText(e)}{/if}</span>
          {#if live}
            <button type="button" class="shbtn" onclick={() => killShell(task.id, e.run_id)} title="Stop the command (its whole process group)">Stop</button>
          {:else if !task.done_at}
            <button type="button" class="shbtn" onclick={() => sendShellToComposer(task.id, e)} title="Attach the command and its output to your next message (the agent has not seen it)">Send to agent</button>
          {/if}
        </div>
        {#if e.output && !shut}<pre class="shout">{e.output}</pre>{/if}
        <div class="shnote">your command · not sent to the agent{#if shut} · <button type="button" class="shmore" onclick={() => (shellShut[e.seq] = false)}>{lineCount(e.output)} {lineCount(e.output) === 1 ? 'line' : 'lines'} of output hidden</button>{/if}</div>
      </div>
    {/if}
  {/if}
  {@render turnEnd(bi)}
{/snippet}

{#snippet turnEnd(bi: number)}
  {#if turnEndsAt.get(bi)?.length}
    <!-- Several turns ending at the same place (snapshots taken with no transcript between them) share one wrapped row. -->
    <div class="turnend">
      {#each turnEndsAt.get(bi) ?? [] as n (n)}
        {@const t = turnByN.get(n)}
        <button class="ghost" onclick={() => openTurnDiff(n)} title="Show what turn {n} changed in the Diff tab">
          <span class="tn">Turn {n}</span>{#if t?.stats}<span class="ts">{statsText(t.stats)}</span>{:else}<span class="ts">diff</span>{/if}
        </button>
      {/each}
    </div>
  {/if}
{/snippet}

<div class="wrap">
  <div class="scroll" data-scroll bind:this={scroller} onscroll={onScroll} onwheel={release}>
    <div class="col" bind:this={col}>
      {#if entries.length === 0}<div class="empty">{agent ? 'Nothing recorded for this subagent yet.' : "No messages yet. The agent's first reply will appear here."}</div>{/if}
      {#if start > 0}<button type="button" class="morekids earlier" onclick={showEarlier}>Show earlier ({start} more)</button>{/if}
      {#each drawn as b, di (b.kind === 'tool' ? 'u' + b.use.seq : 'e' + b.e.seq)}
        {@const bi = start + di}
        {@const bseq = b.kind === 'tool' ? b.use.seq : b.e.seq}
        {@const run = runOf.get(bi)}
        {#if shownWithRewinds(bseq, rewinds, rewindOpen)}
          {#if run && !runOpen[seqOf(blocks[run.start])]}
            {#if run.start === bi}
              {#if isRewound(bseq, rewinds)}<div class="rwd">{@render runHead(run, false)}</div>{:else}{@render runHead(run, false)}{/if}
              {#each { length: run.end - run.start + 1 } as _, i (i)}{@render turnEnd(run.start + i)}{/each}
            {/if}
          {:else}
            {#if run?.start === bi}{@render runHead(run, true)}{/if}
            {#if isRewound(bseq, rewinds)}<div class="rwd">{@render blockView(b, bi)}</div>{:else}{@render blockView(b, bi)}{/if}
          {/if}
        {/if}
      {/each}
      {#if agent}
        <!-- read-only: TaskPane's strip has its state and Stop -->
      {:else if task.starting}
        <div class="activity" role="status" aria-live="polite" data-activity="starting">
          <span class="spin" aria-hidden="true"></span>
          <span>{startingLabel(task.starting)}</span>
        </div>
      {:else if activity.kind !== 'none'}
        <div class="activity" role="status" aria-live="polite" data-activity={activity.kind}>
          <span class="spin" aria-hidden="true"></span>
          <span>{activityLabel(activity, nowMs)}</span>
          {#if task.activity?.subagents.some((w) => w.status === 'running')}<button class="link" onclick={() => openAgent(task.id)}>Open subagent</button>{/if}
        </div>
      {/if}
    </div>
  </div>
  {#if !agent}
    <LimitResumeBar {task} />
    <Composer {task} />
  {/if}
</div>

<style>
  .wrap { display: flex; flex-direction: column; flex: 1; min-height: 0; --col: 780px; }
  /* Never scrolls sideways: wide content wraps or scrolls in its own box, and .col clips the rest. `clip` rather than
     `hidden`, which scrollIntoView can still shift. The side padding is on .col so focus rings have room inside the clip. */
  .scroll { --pad: var(--sp-4); flex: 1; overflow-y: auto; padding: var(--sp-5) 0 var(--sp-4); }
  .col { max-width: calc(var(--col) + 2 * var(--pad)); margin: 0 auto; padding: 0 var(--pad); overflow-x: clip; display: flex; flex-direction: column; gap: var(--sp-4); }
  .empty { color: var(--fg-faint); text-align: center; padding: var(--sp-6) var(--sp-4); }

  /* you: a quiet tinted block with an accent rail */
  .user { display: flex; flex-direction: column; gap: 2px; }
  .setstatus { display: inline-flex; align-items: center; gap: 6px; margin: 2px 0; padding: 1px 9px; border-radius: var(--r-pill); background: var(--ctl); color: var(--fg-dim); font-size: var(--fs-xs); max-width: 100%; }
  .setstatus i { flex: none; width: 6px; height: 6px; border-radius: 50%; background: var(--fg-faint); }
  .setstatus .slabel { font-weight: 600; white-space: nowrap; }
  .setstatus .sreason { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .setstatus .sbad { color: var(--err); font-weight: 600; }
  .setstatus.st-done { color: var(--ok); } .setstatus.st-done i { background: var(--ok); }
  .setstatus.st-needs_input { color: var(--warn); } .setstatus.st-needs_input i { background: var(--warn); }
  .setstatus.st-blocked { color: var(--err); } .setstatus.st-blocked i { background: var(--err); }
  .creply { margin: 2px 0; padding: 4px 10px; border-left: 3px solid var(--accent); background: var(--bg-elev); border-radius: 0 var(--r) var(--r) 0; font-size: var(--fs-sm); }
  .creply.chain { margin-top: 0; }
  /* A message between two tasks' agents: neither the user's bubble nor the agent's prose. */
  .amsg { margin: 2px 0; padding: var(--sp-2) var(--sp-3); border: 1px solid var(--border); border-left: 3px solid var(--accent-2, var(--accent)); border-radius: 0 var(--r) var(--r) 0; background: var(--bg-elev); }
  .amsg.in { border-left-style: double; border-left-width: 4px; }
  .amsg.run { opacity: 0.75; }
  .amsg.err { border-left-color: var(--err); }
  .amhead { display: flex; align-items: baseline; flex-wrap: wrap; gap: 4px; color: var(--fg-dim); font-size: var(--fs-xs); }
  .amhead time { margin-left: auto; flex: none; color: var(--fg-faint); }
  .amdir { color: var(--accent); font-weight: 700; }
  .tasklink { background: none; border: 0; padding: 0; font: inherit; font-weight: 600; color: var(--accent); cursor: pointer; text-decoration: underline; text-underline-offset: 2px; }
  .tasklink:hover { color: var(--fg-title); }
  .ambody { margin-top: 2px; }
  .amsg { position: relative; }
  /* Long messages show their first few lines until expanded. */
  .amsg.shut { padding-top: 3px; padding-bottom: 3px; }
  .amsg.shut .amhead { flex-wrap: nowrap; white-space: nowrap; }
  .amfold { flex: none; width: 1em; background: none; border: 0; padding: 0; font: inherit; color: var(--fg-faint); cursor: pointer; }
  .amfold:hover { color: var(--fg); }
  .ampre { flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; text-align: left; background: none; border: 0; padding: 0 0 0 4px; font: inherit; font-size: var(--fs-sm); color: var(--fg); cursor: pointer; }
  .amgap { flex: 1 1 auto; }
  .amline { cursor: text; overflow-wrap: anywhere; white-space: normal; font-family: var(--sans); }
  .amline :global(*) { display: inline; margin: 0; padding: 0; font-size: inherit; }
  .amline :global(code) { padding: 0 3px; }
  .amsg.shut .tasklink { flex: none; max-width: 40%; overflow: hidden; text-overflow: ellipsis; }
  /* A burst of agent messages / subtask-stopped notices, folded into one line. */
  .chatter { display: flex; align-items: baseline; gap: 6px; width: 100%; margin: 2px 0; padding: 3px var(--sp-3); border: 1px dashed var(--border); border-left: 3px solid var(--accent-2, var(--accent)); border-radius: 0 var(--r) var(--r) 0; background: none; font: inherit; font-size: var(--fs-xs); color: var(--fg-dim); text-align: left; cursor: pointer; white-space: nowrap; }
  .chatter:hover { background: var(--bg-elev); color: var(--fg); }
  .chatter.opened { border-style: none none none solid; padding-top: 0; padding-bottom: 0; }
  .chatter .caret { color: var(--fg-faint); }
  .chatter .csum { font-weight: 600; flex: none; }
  .chatter .cnames { flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; color: var(--fg-faint); }
  .chatter time { margin-left: auto; flex: none; color: var(--fg-faint); }
  .amsg .rtag { padding: 0 6px; border-radius: 9px; }
  .amsg .rtag.bad { background: var(--err-soft); color: var(--err); }
  .creply.err { border-left-color: var(--err); }
  .creply .chead { color: var(--fg-dim); font-size: var(--fs-xs); }
  .creply .cbody { white-space: pre-wrap; overflow-wrap: anywhere; margin-top: 2px; }
  .creply .rtag { margin-left: 6px; padding: 0 6px; border-radius: 9px; background: var(--ok-soft); color: var(--ok); }
  .creply .rtag.bad { background: var(--err-soft); color: var(--err); }
  .bubble { background: var(--bg-elev); border-left: 3px solid color-mix(in srgb, var(--accent) 70%, transparent); border-radius: 0 var(--r) var(--r) 0; padding: var(--sp-2) var(--sp-3); white-space: pre-wrap; overflow-wrap: anywhere; font-size: var(--fs-base); }
  .atts { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 6px; }
  .umeta { display: flex; justify-content: flex-end; gap: var(--sp-2); font-size: var(--fs-xs); color: var(--fg-faint); }
  .queued { color: var(--warn); font-weight: 600; }
  .steered { color: var(--accent); font-weight: 600; }
  .bubble .ucode { display: block; margin: var(--sp-2) 0; padding: var(--sp-2) var(--sp-3); background: var(--bg-sunk); border-radius: var(--r); font-family: var(--mono); font-size: var(--fs-code); line-height: 1.5; white-space: pre; overflow-x: auto; overflow-wrap: normal; }
  .bubble .ucode:first-child { margin-top: 0; }
  .bubble .ucode:last-child { margin-bottom: 0; }
  .bubble .ucode code { font: inherit; background: none; padding: 0; }
  .bubble { position: relative; }
  .bubble.clamped { max-height: 22em; overflow: hidden; padding-bottom: 2.6em; }
  .bubble.clamped::after { content: ''; position: absolute; left: 0; right: 0; bottom: 0; height: 4.5em; background: linear-gradient(transparent, var(--bg-elev) 70%); pointer-events: none; }
  .bubble .more { position: absolute; z-index: 1; left: var(--sp-3); bottom: var(--sp-2); padding: 2px 8px; font-size: var(--fs-xs); border-radius: var(--r-pill); border: 1px solid var(--border); background: var(--bg-elev); color: var(--fg-dim); cursor: pointer; }
  .bubble:not(.clamped) .more { position: static; display: block; margin-top: var(--sp-2); }
  .bubble .more:hover { color: var(--fg); border-color: var(--accent); }
  .paste { display: block; margin: var(--sp-1) 0; }
  .paste:first-child { margin-top: 0; }
  .paste:last-child { margin-bottom: 0; }
  .pasteTag { max-width: 100%; display: inline-flex; align-items: center; gap: 6px; padding: 1px 8px; font: inherit; font-size: var(--fs-sm); color: var(--fg-dim); background: var(--ctl); border: 1px solid var(--border); border-radius: var(--r-pill); cursor: pointer; vertical-align: baseline; white-space: nowrap; }
  .pasteTag .mono { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .pasteTag:hover { color: var(--fg); border-color: var(--accent); }
  .pasteTag .caret { font-size: 0.8em; transition: transform 120ms; }
  .paste.open .caret { transform: rotate(90deg); }
  .pasteBody { display: block; margin-top: var(--sp-1); padding: var(--sp-2) var(--sp-3); max-height: 28em; overflow: auto; background: var(--bg-sunk); border-radius: var(--r); font-family: var(--mono); font-size: var(--fs-code); line-height: 1.5; }
  .pasteBody .ucode { background: var(--bg-elev); }
  .perm .pnote { margin: var(--sp-1) 0 0; font-size: var(--fs-sm); color: var(--fg-dim); }
  .perm.plan .planbody { max-height: 60vh; overflow-y: auto; padding: var(--sp-2) var(--sp-3); margin: var(--sp-2) 0; background: var(--bg-sunk); border-radius: var(--r); font-size: var(--fs-base); line-height: var(--lh-read, 1.6); }
  .bubble.waiting { border-left-style: dashed; opacity: 0.85; }
  .user.withdrawn .bubble { text-decoration: line-through; color: var(--fg-faint); border-left-color: var(--border-strong); background: transparent; }
  .wd { color: var(--fg-faint); font-style: italic; }
  .takeback { padding: 0 6px; height: 18px; line-height: 1; font-size: var(--fs-xs); border-radius: var(--r-pill); border: 0; background: var(--ctl); color: var(--fg-dim); cursor: pointer; }
  .takeback:hover { color: var(--err); background: var(--err-soft); }

  /* the agent: set as a document */
  .asst { max-width: 100%; }
  .ameta { font-size: var(--fs-xs); color: var(--fg-faint); margin-top: 2px; }
  .md { font-family: var(--serif); font-size: var(--fs-md); line-height: var(--lh-read); overflow-wrap: anywhere; color: var(--fg); font-variant-numeric: normal; }
  .md :global(p) { margin: 0 0 0.8em; }
  .md :global(p:last-child) { margin-bottom: 0; }
  .md :global(p.h) { font-family: var(--sans); font-weight: 650; line-height: var(--lh-tight); margin: 1.2em 0 0.4em; }
  .md :global(p.h1) { font-size: var(--fs-xl); } .md :global(p.h2) { font-size: var(--fs-lg); } .md :global(p.h3), .md :global(p.h4) { font-size: var(--fs-md); }
  .md :global(ul), .md :global(ol) { margin: 0 0 0.8em; padding-left: 1.4em; }
  .md :global(li) { margin: 0.2em 0; }
  .md :global(li > p) { margin: 0 0 0.4em; }
  .md :global(li > ul), .md :global(li > ol) { margin: 0.2em 0 0.4em; }
  .md :global(li > .codeblock > pre.code) { margin: 0.4em 0; }
  .md :global(li.task) { list-style: none; margin-left: -1.2em; }
  .md :global(code) { font-family: var(--mono); font-size: 0.84em; background: var(--ctl); border: 0; padding: 0.1em 0.4em; border-radius: var(--r-sm); }
  .md :global(pre.code) { font-size: var(--fs-code); line-height: 1.5; background: var(--bg-sunk); border: 0; border-radius: var(--r-lg); padding: var(--sp-3); overflow-x: auto; margin: 0 0 0.9em; white-space: pre; max-height: none; }
  .md :global(.copycode) { top: 6px; right: 6px; width: 32px; height: 32px; }
  .md :global(pre.code code) { background: none; border: 0; padding: 0; font-size: inherit; }
  .md :global(blockquote) { margin: 0 0 0.8em; padding: 0 var(--sp-3); border-left: 3px solid var(--border-strong); color: var(--fg-dim); }
  .md :global(a) { color: var(--accent); }
  .md :global(hr) { border: 0; border-top: 1px solid var(--border); margin: 1.2em 0; }
  .md :global(table) { display: block; max-width: 100%; overflow-x: auto; border-collapse: collapse; font-family: var(--sans); font-size: var(--fs-sm); margin: 0 0 0.9em; }
  .md :global(th), .md :global(td) { border: 1px solid var(--border); padding: 3px 10px; text-align: left; }
  .md :global(th) { background: var(--bg-sunk); }
  .cursor { color: var(--accent); animation: blink 1s steps(2) infinite; }
  @keyframes blink { 50% { opacity: 0; } }

  /* tool calls: collapsed, one line each, chained into a single rail */
  /* Long transcripts: off-screen entries skip style/layout/paint. Not the live ones (running tools flash, permission/question rings overflow the box). */
  .tool { border: 1px solid transparent; border-radius: var(--r); background: var(--bg-elev); }
  /* `!` shell runs: the user's own commands, never shown to the agent */
  .shellrun { border: 1px solid var(--border); border-left: 3px solid var(--warn); border-radius: var(--r); background: var(--bg-sunk); font-size: var(--fs-sm); }
  .shellrun.bad { border-left-color: var(--err); }
  .shhead { display: flex; align-items: center; gap: var(--sp-2); padding: 4px var(--sp-2) 4px var(--sp-3); }
  .shfold { flex: none; width: 16px; padding: 0; margin-left: calc(-1 * var(--sp-1)); background: none; border: 0; color: var(--fg-faint); font-size: 10px; cursor: pointer; }
  .shfold:hover, .shmore:hover { color: var(--fg); }
  .shmore { padding: 0; background: none; border: 0; color: var(--fg-dim); font: inherit; text-decoration: underline dotted; cursor: pointer; }
  .shprompt { font-family: var(--mono); font-weight: 700; color: var(--warn); }
  .shcmd { flex: 1; min-width: 0; overflow-wrap: anywhere; color: var(--fg-title); }
  .shstat { flex: none; display: inline-flex; align-items: center; gap: 5px; font-size: var(--fs-xs); font-weight: 600; color: var(--ok); }
  .shellrun.live .shstat { color: var(--fg-dim); font-weight: 400; }
  .shellrun.bad .shstat { color: var(--err); }
  .shbtn { flex: none; height: 22px; padding: 0 8px; border-radius: var(--r-pill); border: 1px solid var(--border); background: var(--bg-elev); color: var(--fg-dim); font-size: var(--fs-xs); cursor: pointer; }
  .shbtn:hover { color: var(--fg); border-color: var(--accent); }
  .shout { margin: 0; padding: 6px var(--sp-3) 8px; max-height: 24em; overflow: auto; white-space: pre-wrap; overflow-wrap: anywhere; font-family: var(--mono); font-size: var(--fs-code); color: var(--fg); border-top: 1px solid var(--border); }
  .shnote { padding: 2px var(--sp-3) 4px; font-size: var(--fs-xs); color: var(--fg-faint); }
  .tool.chain { margin-top: calc(3px - var(--sp-4)); } /* consecutive calls sit close together */
  .tool.err { border-color: color-mix(in srgb, var(--err) 50%, var(--border)); background: color-mix(in srgb, var(--err) 5%, var(--bg-elev)); }
  .thead { display: flex; align-items: center; gap: var(--sp-2); width: 100%; text-align: left; background: none; border: 0; border-radius: var(--r); padding: 3px var(--sp-3) 3px var(--sp-2); color: var(--fg-dim); font-size: var(--fs-sm); }
  .thead:hover { background: var(--ctl); }
  .thead { transition: background-color var(--ease); }
  .caret { width: 10px; color: var(--fg-faint); font-size: 10px; }
  .tname { font-weight: 600; color: var(--fg-title); font-size: var(--fs-sm); }
  .tsum { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--fg-dim); font-size: var(--fs-xs); }
  .tstat { color: var(--ok); font-size: var(--fs-xs); font-weight: 600; }
  .tool.err .tstat { color: var(--err); }
  /* subagents and background tasks: a distinct block with an accent rail while running */
  .tool.subw { border-left: 3px solid var(--border-strong); position: relative; }
  .tool.subw.run .thead { padding-right: 30px; }
  .stopbtn { position: absolute; top: 2px; right: 4px; width: 22px; height: 22px; line-height: 1; padding: 0; border: 0; border-radius: var(--r); background: none; color: var(--fg-dim); font-size: 16px; }
  .stopbtn:hover { background: var(--ctl); color: var(--err); }
  .openbtn { position: absolute; top: 2px; right: 4px; width: 22px; height: 22px; padding: 3px; border: 0; border-radius: var(--r); background: none; color: var(--fg-faint); }
  .openbtn.shift { right: 28px; }
  .bgbtn { position: absolute; top: 3px; right: 4px; height: 20px; padding: 0 6px; border: 1px solid var(--border); border-radius: var(--r); background: var(--bg-elev); color: var(--fg-dim); font-size: 11px; line-height: 1; }
  .bgbtn.shift { right: 52px; }
  .bgbtn:hover { color: var(--accent); border-color: var(--accent); }
  .tool.fg { position: relative; }
  .tool.fg .thead { padding-right: 36px; }
  .tool.subw.run[data-kind='subagent']:has(.bgbtn) .thead { padding-right: 90px; }
  .openbtn:hover { background: var(--ctl); color: var(--accent); }
  .openbtn svg { width: 100%; height: 100%; fill: none; stroke: currentColor; stroke-width: 1.4; }
  .tool.subw[data-kind='subagent'] .thead { padding-right: 30px; }
  .tool.subw.run[data-kind='subagent'] .thead { padding-right: 56px; }
  .activity .link { border: 0; background: none; padding: 0; color: var(--accent); font: inherit; cursor: pointer; text-decoration: underline; }
  .tool.subw.run { border-left-color: var(--accent); background: color-mix(in srgb, var(--accent) 5%, var(--bg-elev)); }
  .tool.subw[data-subwork='done'] { border-left-color: color-mix(in srgb, var(--ok) 60%, var(--border)); }
  .tool.subw.err { border-left-color: var(--err); }
  .tool.subw .tsum { font-family: var(--sans); font-variant-numeric: tabular-nums; min-width: min(12em, 35%); }
  /* One line however long the command; expand the block for all of it. */
  .tool.subw .tname { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .tool.subw.run .tstat { color: var(--accent); }
  .kid { margin: 2px 0; border-left: 2px solid var(--border); }
  .kid.err { border-left-color: var(--err); }
  .kid .thead { padding-top: 1px; padding-bottom: 1px; }
  .morekids { display: block; margin: 2px 0 2px 2px; padding: 1px 8px; font-size: var(--fs-xs); color: var(--fg-dim); background: var(--ctl); border: 0; border-radius: var(--r-pill); cursor: pointer; }
  .morekids:hover { color: var(--fg); }
  .morekids.earlier { align-self: center; }
  details.prompt > summary { cursor: pointer; list-style: none; }
  details.prompt > summary::before { content: '▸ '; font-size: 9px; }
  details.prompt[open] > summary::before { content: '▾ '; }
  .report { font-size: var(--fs-base); max-height: 360px; overflow-y: auto; padding: var(--sp-2) var(--sp-3); background: var(--bg-sunk); border-radius: var(--r); }
  ul.files { list-style: none; margin: 0; padding: 0; font-size: var(--fs-xs); }
  ul.files li { display: flex; gap: var(--sp-2); align-items: baseline; padding: 1px 0; }
  ul.files li .mono { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  ul.files li.err .mono { color: var(--err); }
  .estat { flex: none; display: inline-flex; gap: 6px; font-size: var(--fs-xs); font-family: var(--mono); font-variant-numeric: tabular-nums; }
  .estat .bad { color: var(--err); font-family: var(--sans); }
  .add { color: var(--ok); }
  .del { color: var(--err); }
  .ediff .efile { display: flex; gap: var(--sp-2); align-items: baseline; justify-content: space-between; font-size: var(--fs-xs); margin-bottom: 4px; }
  .ediff .efile .mono { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .ecode { margin: 0; background: var(--bg-sunk); border-radius: var(--r); padding: var(--sp-2) 0; overflow: auto; max-height: 320px; font-family: var(--mono); font-size: var(--fs-xs); line-height: 1.45; white-space: pre; }
  .ecode span { display: inline-block; min-width: 100%; padding: 0 var(--sp-3); box-sizing: border-box; }
  .ecode .del { background: color-mix(in srgb, var(--err) 10%, transparent); color: var(--fg); }
  .ecode .add { background: color-mix(in srgb, var(--ok) 10%, transparent); color: var(--fg); }
  .ecode .esep { color: var(--fg-faint); }
  .eres { margin-top: 4px; color: var(--err); }
  :global(.flash) { animation: flash 1.4s ease-out; }
  @keyframes flash { from { box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent) 45%, transparent); } to { box-shadow: 0 0 0 3px transparent; } }
  .small { font-size: var(--fs-xs); } .dim { color: var(--fg-faint); }
  .spin { display: inline-block; width: 10px; height: 10px; border: 2px solid var(--border-strong); border-top-color: var(--accent); border-radius: 50%; animation: spin 0.8s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  .tbody { border-top: 1px solid var(--border); padding: var(--sp-2) var(--sp-3) var(--sp-3); }
  .lbl { font-size: var(--fs-xs); font-weight: 600; color: var(--fg-faint); margin: var(--sp-1) 0 2px; }
  pre.code { margin: 0; background: var(--bg-sunk); border-radius: var(--r); padding: var(--sp-2) var(--sp-3); overflow-x: auto; white-space: pre-wrap; overflow-wrap: anywhere; max-height: 280px; overflow-y: auto; font-size: var(--fs-xs); line-height: 1.5; }

  .think { color: var(--fg-faint); margin-top: calc(var(--sp-2) * -1); }
  .think .thead { padding: 1px var(--sp-2) 1px 2px; width: auto; color: var(--fg-faint); border-radius: var(--r-sm); }
  .think .thead.static { cursor: default; }
  .think .thead.static:hover { background: none; }
  .tlabel { font-size: var(--fs-sm); font-style: italic; }
  .ttext { margin: 2px 0 2px 12px; padding-left: var(--sp-3); border-left: 2px solid var(--border-strong); color: var(--fg-dim); font-family: var(--serif); font-style: italic; font-size: var(--fs-base); line-height: var(--lh-read); white-space: pre-wrap; overflow-wrap: anywhere; max-height: 320px; overflow-y: auto; }
  .activity { display: flex; align-items: center; gap: var(--sp-2); color: var(--fg-dim); font-size: var(--fs-sm); padding: 2px 0; font-variant-numeric: tabular-nums; }

  .perm { border: 1px solid transparent; border-radius: var(--r-lg); padding: var(--sp-3); background: var(--bg-elev); }
  .perm.live { border-color: color-mix(in srgb, var(--warn) 45%, transparent); background: var(--warn-soft); }
  .perm.focus { box-shadow: 0 0 0 3px color-mix(in srgb, var(--warn) 30%, transparent); }
  .phead { display: flex; gap: var(--sp-2); align-items: baseline; margin-bottom: var(--sp-2); }
  .pbtns { display: flex; gap: var(--sp-2); margin-top: var(--sp-3); flex-wrap: wrap; }
  .pbtns kbd { margin-left: 4px; }
  .sys { overflow-wrap: anywhere; font-size: var(--fs-xs); color: var(--fg-faint); text-align: center; }
  /* orochi's own messages to the agent: one quiet line, opens to the full text */
  .notice { display: flex; flex-direction: column; align-items: center; gap: 4px; }
  .nhead { background: none; border: 0; padding: 0; font: inherit; font-size: var(--fs-xs); color: var(--fg-faint); cursor: pointer; }
  .nhead:hover { color: var(--fg-dim); }
  .ntext { max-width: 100%; overflow-wrap: anywhere; font-size: var(--fs-sm); color: var(--fg-dim); white-space: pre-wrap; padding: var(--sp-2) var(--sp-3); border-left: 3px solid var(--border-strong); border-radius: var(--r-lg); background: var(--ctl); }
  .callout { display: flex; gap: var(--sp-3); align-items: flex-start; padding: var(--sp-3); border-radius: var(--r-lg); border: 0; border-left: 3px solid; font-size: var(--fs-sm); }
  .callout.error { background: var(--err-soft); border-color: var(--err); color: var(--err); }
  .callout.warning { background: var(--warn-soft); border-color: var(--warn); color: var(--warn); }
  .cicon { flex: none; width: 20px; height: 20px; border-radius: 50%; display: grid; place-items: center; font-weight: 800; font-size: var(--fs-xs); color: var(--bg-elev); }
  .callout.error .cicon { background: var(--err); }
  .callout.warning .cicon { background: var(--warn); }
  .ctext { color: var(--fg); margin-top: 2px; overflow-wrap: anywhere; white-space: pre-wrap; }
  .cacts { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2) var(--sp-3); margin-top: var(--sp-2); }
  @media (prefers-reduced-motion: reduce) {
    .spin, .cursor { animation: none; }
    .activity .spin { border-top-color: var(--accent); border-right-color: var(--accent); }
  }
  @media (max-width: 800px) {
    .scroll { --pad: var(--sp-3); padding: var(--sp-3) 0; }
    .pbtns button { flex: 1; padding: 10px; font-size: var(--fs-base); }
    .pbtns kbd { display: none; }
  }
  /* rewound part of the conversation: shown dimmed under its open `rewind` bar */
  .rwd { display: flex; flex-direction: column; gap: var(--sp-4); opacity: 0.55; }
  .rwd:hover { opacity: 0.8; }
  .rwbar { display: flex; justify-content: center; }
  .rwbar button { display: inline-flex; gap: 6px; align-items: baseline; font-size: var(--fs-xs); color: var(--fg-dim); background: var(--ctl); border: 1px dashed var(--border-strong); border-radius: var(--r-pill); padding: 2px 10px; }
  .rwbar button:hover { color: var(--fg); border-color: var(--accent); }
  .rwbar.open button { border-style: solid; }
  .umeta { align-items: center; }
  .pmenu { opacity: 0; transition: opacity var(--ease); }
  .user:hover .pmenu, .pmenu:focus-within { opacity: 1; }
  @media (hover: none) { .pmenu { opacity: 1; } }
  .turnend { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 0 2px; margin: 2px 0 10px; }
  .turnend button { display: inline-flex; gap: 6px; align-items: baseline; font-size: var(--fs-xs); color: var(--fg-faint); background: transparent; border: 0; border-radius: 999px; padding: 1px 8px; }
  .turnend button:hover { color: var(--accent); background: var(--accent-soft); }
  .tn { font-weight: 600; }
  .ts { font-family: var(--mono); }
</style>
