<script lang="ts">
  import { transcriptCtl } from '../lib/transcriptwindow';
  import { keyHint } from '../lib/commands';
  import { isQuestionTool } from '../lib/questions';
  import { safeHref } from '../lib/format';
  import { taskPrRef } from '../lib/branches';
  import { cancelRename, closePane, renameTask, currentTask, interrupt, archiveTask, unarchiveTask, requestDelete, openSettingsPicker, setAutoResume, finishing, pendingComments, prForTask, openAgent, prLabel, reportFor, setTab, store, terminalAllowed, toast, ui } from '../lib/app.svelte';
  import OverflowMenu from './OverflowMenu.svelte';
  import { taskHeadStatus } from '../lib/headmeta';
  import UsageMeter from './UsageMeter.svelte';
  import { chipText, chipTitle, effectiveOf, modeRisk, type SettingField } from '../lib/taskSettings';
  import Transcript from './Transcript.svelte';
  import TodoPanel from './TodoPanel.svelte';
  import SubagentView from './SubagentView.svelte';
  import DiffView from './DiffView.svelte';
  import TerminalView from './TerminalView.svelte';
  import ReportView from './ReportView.svelte';
  import { awaitingCount, pendingCount as reportPendingCount } from '../lib/report';
  import CommentTray from './CommentTray.svelte';
  import PrDetail from './PrDetail.svelte';
  import RelatedBranches from './RelatedBranches.svelte';
  import NotFound from './NotFound.svelte';
  import ReposView from './ReposView.svelte';
  import ForgeView from './ForgeView.svelte';
  import RulesView from './RulesView.svelte';
  import PrTable from './PrTable.svelte';
  import { tick } from 'svelte';
  import { subworkSummary } from '../lib/subwork';
  import { limitResumeText, limitWindows, limitsFor } from '../lib/limits';
  import { inPlanMode } from '../lib/planmode';
  import { VENDOR_LABEL, can, capsOf, vendorLock, vendorOf } from '../lib/capabilities';
  import { copyText } from '../lib/clipboard';

  const task = $derived(currentTask());
  const pending = $derived(task ? pendingComments(task.id) : []);
  // Pending comments count where they live: on diff lines (Diff tab) or on report items (Report tab).
  const pendingCount = $derived(pending.filter((c) => !c.report_item).length);
  const pendingOnItems = $derived(pending.length - pendingCount);
  const linkedPr = $derived(task ? prForTask(task.id) : null);
  const report = $derived(task ? reportFor(task.id) : []);
  const reportAwaiting = $derived(awaitingCount(report));
  const reportPending = $derived(reportPendingCount(report) + pendingOnItems);
  // Copy the branch name; the icon turns into a check for a moment.
  let copiedBranch = $state<string | null>(null);
  let copiedTimer: ReturnType<typeof setTimeout> | undefined;
  async function copyBranch(name: string) {
    try {
      await copyText(name);
      copiedBranch = name;
      clearTimeout(copiedTimer);
      copiedTimer = setTimeout(() => (copiedBranch = null), 1500);
    } catch {
      toast('Could not copy to the clipboard', 'error');
    }
  }
  const planning = $derived(!!task && !task.done_at && inPlanMode(store.transcripts[task.id]));
  const eff = $derived(task ? effectiveOf(task, ui.options) : null);
  const caps = $derived(capsOf(task, ui.options));
  // No effort chip for a backend without effort levels.
  const chipFields = $derived<SettingField[]>(caps.efforts.length ? ['permission_mode', 'model', 'effort'] : ['permission_mode', 'model']);
  const vendor = $derived(vendorLock(task));
  let draft = $state('');
  let finished = false;
  const editing = $derived(!!task && ui.renaming === task.id);
  function titleInput(el: HTMLInputElement) {
    draft = task?.title ?? '';
    finished = false;
    el.focus();
    // bind:value writes the input after this action runs, which would drop the selection.
    queueMicrotask(() => { el.focus(); el.select(); });
  }
  async function commit(el: HTMLInputElement, why: 'enter' | 'blur') {
    if (finished || !task) return;
    const id = task.id;
    const ok = await renameTask(id, draft);
    if (!ok && why === 'enter') { el.focus(); return; } // keep editing; a toast says why
    finished = true;
    if (ui.renaming === id) cancelRename();
    if (why === 'enter') ui.focus = 'pane';
  }
  function titleKey(e: KeyboardEvent) {
    const el = e.currentTarget as HTMLInputElement;
    if (e.isComposing) return;
    if (e.key === 'Enter') { e.preventDefault(); void commit(el, 'enter'); }
    else if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); finished = true; cancelRename(); }
  }
  const subSummary = $derived(task && can(task, 'sub_work', ui.options) ? subworkSummary(task.activity) : null);
  // A usage limit stopped the turn: when orochi resumes it (ticks while pending).
  let limitNow = $state(Date.now());
  $effect(() => {
    if (!task?.limit_resume_at) return;
    limitNow = Date.now();
    const t = setInterval(() => (limitNow = Date.now()), 30_000);
    return () => clearInterval(t);
  });
  // Only a Pro/Max subscription has limits to resume after (the daemon has seen them reported).
  const taskVendor = $derived(task ? (vendorLock(task) ?? vendorOf(task.model)) : null);
  const taskLimits = $derived(limitsFor(store.usage, taskVendor));
  const onPlan = $derived(limitWindows(taskLimits).length > 0);
  const limitChip = $derived(task && !task.done_at ? limitResumeText(task.limit_resume_at, taskLimits, limitNow) : null);
  /** A running subagent opens its conversation; background jobs alone (nothing to read but their output) are scrolled to. */
  async function showSubWork() {
    if (!task) return;
    if (task.activity?.subagents.some((w) => w.status === 'running')) return openAgent(task.id);
    if (ui.tab !== 'transcript') {
      setTab('transcript');
      await tick();
    }
    const running = () => document.querySelector<HTMLElement>('[data-scroll] [data-subwork="running"]');
    if (!running() && task.activity?.background.some((w) => w.status === 'running')) await transcriptCtl.showAll?.();
    const el = running() ?? document.querySelector<HTMLElement>('[data-scroll] .activity');
    el?.scrollIntoView({ block: 'center', behavior: 'smooth' });
    el?.classList.add('flash');
    setTimeout(() => el?.classList.remove('flash'), 1400);
  }
  // The PR tab exists while the task has a linked PR (and while a deep link to it waits for the PR list).
  // The Terminal tab while the task is not finished (and never for a mobile client).
  const tabs = $derived([
    ['transcript', 'Transcript', '1'], ['diff', 'Diff', '2'],
    ...(task && terminalAllowed() ? [['terminal', 'Terminal', '3'] as const] : []),
    ...(linkedPr || ui.tab === 'pr' ? [['pr', 'PR', '4'] as const] : []),
    // The Report tab once the agent has recorded something (or while it is open).
    ...(report.length || ui.tab === 'report' ? [['report', 'Report', '5'] as const] : []),
  ] as const);
  // Every pending prompt of this task is an AskUserQuestion: say "Has a question", not "Needs approval".
  const onlyQuestions = $derived.by(() => {
    const ps = Object.values(store.permissions).filter((p) => p.task_id === task?.id);
    return !!task && ps.length > 0 && ps.every((p) => isQuestionTool(p.tool));
  });
  // Phones: only the title row shows; everything else sits behind a toggle (collapsed per task view, not persisted).
  let detailsOpen = $state(false);
  $effect(() => { void task?.id; detailsOpen = false; });
  const phone = () => typeof window !== 'undefined' && !!window.matchMedia?.('(max-width: 800px)').matches;
  function titleTap() { if (phone()) detailsOpen = !detailsOpen; }
  const hs = $derived(task ? taskHeadStatus(task, onlyQuestions ? task.pending_permissions : 0) : null);
</script>

{#snippet head(title: string, sub: string, mono = false)}
  <div class="head">
    <button class="ghost back" onclick={closePane} aria-label="Back to list"><svg viewBox="0 0 16 16" aria-hidden="true"><path d="m10 2.5-5.5 5.5 5.5 5.5" /></svg></button>
    <div class="titles"><h1 class="title">{title}</h1><div class="sub"><span class:mono>{sub}</span></div></div>
  </div>
{/snippet}

{#if ui.missing}
  <div class="wrap" class:focus={ui.focus === 'pane'}>
    {@render head(`Unavailable ${ui.missing.what}`, ui.missing.label, true)}
    <div class="body"><NotFound /></div>
  </div>
{:else if ui.rulesOpen}
  <div class="wrap" class:focus={ui.focus === 'pane'}>
    {@render head('Rules', 'rules.toml')}
    <div class="body"><RulesView /></div>
  </div>
{:else if ui.reposOpen}
  <div class="wrap" class:focus={ui.focus === 'pane'}>
    {@render head('Repos', 'configured repositories')}
    <div class="body"><ReposView /></div>
  </div>
{:else if ui.forgeOpen}
  <div class="wrap" class:focus={ui.focus === 'pane'}>
    {@render head('Forge', 'status and recent events')}
    <div class="body"><ForgeView /></div>
  </div>
{:else if ui.prRef}
  <div class="wrap" class:focus={ui.focus === 'pane'}>
    <button class="ghost back prback" onclick={closePane} aria-label="Back to list">‹ Back</button>
    <div class="body">{#key `${ui.prRef.forge}/${ui.prRef.owner}/${ui.prRef.repo}#${ui.prRef.number}`}
      <svelte:boundary onerror={(e) => console.error('PR view failed to render', e)}>
        <PrDetail ref={ui.prRef} />
        {#snippet failed(error, reset)}
          <div class="state crash">
            <p>This pull request could not be displayed.</p>
            <pre class="mono">{error instanceof Error ? (error.stack ?? error.message) : String(error)}</pre>
            <button onclick={reset}>Retry</button>
          </div>
        {/snippet}
      </svelte:boundary>
    {/key}</div>
  </div>
{:else if ui.taskId && !task}
  <div class="wrap" class:focus={ui.focus === 'pane'}>
    {@render head('Task', ui.taskId, true)}
    <div class="body"><div class="state">Loading task…</div></div>
  </div>
{:else if !task && ui.prTable && ui.listMode === 'prs'}
  <PrTable />
{:else if !task}
  <div class="empty">
    <div class="glyph" aria-hidden="true">⌁</div>
    <p class="lead">Welcome</p>
    <p class="hint">Press <kbd>n</kbd> to start a task.</p>
    <p class="hint"><kbd>⌘K</kbd> search and commands &nbsp; <kbd>?</kbd> keybindings</p>
  </div>
{:else}
  <div class="wrap" class:focus={ui.focus === 'pane'}>
    <div class="head tall" class:open={detailsOpen}>
      <button class="ghost back" onclick={closePane} aria-label="Back to list"><svg viewBox="0 0 16 16" aria-hidden="true"><path d="m10 2.5-5.5 5.5 5.5 5.5" /></svg></button>
      <div class="main">
        <div class="r1">
          {#if editing}
            <div class="title editing">
              <input class="rename" use:titleInput bind:value={draft} onkeydown={titleKey} onblur={(e) => void commit(e.currentTarget, 'blur')}
                maxlength="200" spellcheck="false" autocomplete="off" aria-label="Task title (Enter saves, Esc cancels)" />
            </div>
          {:else}
            <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
            <h1 class="title" onclick={titleTap}>{task.title}</h1>
          {/if}
          <button type="button" class="ghost toggle" class:open={detailsOpen} onclick={() => (detailsOpen = !detailsOpen)} aria-expanded={detailsOpen}
            aria-label={detailsOpen ? 'Hide task details' : 'Show task details'}><svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4 6.5 8 10.5 12 6.5" /></svg></button>
          <div class="cluster">
            {#if linkedPr}
              <a class="prchip st-{linkedPr.draft ? 'draft' : linkedPr.state}" href={safeHref(linkedPr.html_url)} target="_blank" rel="noopener"
                title="{task.kind === 'review' ? 'Reviewing' : 'Working on'} {prLabel(linkedPr)}: {linkedPr.title}. Open on the forge.">
                <i></i><span class="ref">{linkedPr.repo}#{linkedPr.number}</span><span class="go" aria-hidden="true">↗</span>
              </a>
            {/if}
            <span class="usageWide"><UsageMeter usage={task.usage} vendor={taskVendor} /></span>
            <div class="actions">
              {#if !task.done_at}
                {#if task.agent_state === 'running'}
                  <button class="danger sm" onclick={() => interrupt(task.id, { keepQueued: true })} title="Interrupt and send your queued messages now (ctrl-c instead puts them back in the message box)">Interrupt</button>
                {/if}
                <button class="done sm" class:busy={finishing[task.id]} disabled={finishing[task.id]} aria-busy={finishing[task.id]} onclick={() => archiveTask(task.id)} title="Stop the agent, free the worktree and archive this task ({keyHint('task.archive')})">{#if finishing[task.id]}<span class="spin" aria-hidden="true"></span>Archiving…{:else}Archive{/if}</button>
              {:else}
                {#if task.archived_at}
                  <button class="sm" onclick={() => unarchiveTask(task.id)} title="Unarchive">Unarchive</button>
                {:else}
                  <button class="sm" onclick={() => archiveTask(task.id)} title="Archive ({keyHint('task.archive')})">Archive</button>
                {/if}
                <OverflowMenu items={[{ label: 'Delete permanently…', danger: true, run: () => requestDelete(task.id) }]} />
              {/if}
            </div>
          </div>
        </div>
        <div class="meta">
          {#if hs}<span class="stat" title={hs.detail ?? hs.label}><i class="dot d-{hs.dot}" class:live={hs.live} aria-hidden="true"></i>{hs.label}</span>{/if}
          {#if planning && caps.plan_mode}<span class="planchip" title="The agent switched itself into plan mode: it explores and writes a plan, and changes nothing until you approve the plan. The mode chip shows the session's configured mode, which applies again after that."><svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3 4h10M3 8h7M3 12h5" /></svg>Planning</span>{/if}
          <span class="usageNarrow"><UsageMeter usage={task.usage} vendor={taskVendor} /></span>
          {#if subSummary && !task.done_at}<button class="subchip" class:on={!!ui.agent} onclick={showSubWork} title="Running now: {subSummary}. Click to see what they are doing." aria-label="Running now: {subSummary}. Show what they are doing"><i></i>{subSummary}</button>{/if}
          {#if limitChip}<span class="limitchip" title="A usage limit stopped the agent's turn. orochi tells it to continue once the window resets (checked at least every 30 minutes). Sending a message cancels this.">{limitChip}</span>{/if}
          <span>{task.repo_name}</span>
          {#if task.branch}<span class="branch"><span class="mono" title={task.branch}>{task.branch}</span><button type="button" class="copy" class:copied={copiedBranch === task.branch} onclick={() => copyBranch(task.branch!)} title={copiedBranch === task.branch ? 'Copied' : 'Copy branch name'} aria-label={copiedBranch === task.branch ? 'Branch name copied' : 'Copy branch name'}>{#if copiedBranch === task.branch}<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3.5 8.5 6.5 11.5 12.5 4.5" /></svg>{:else}<svg viewBox="0 0 16 16" aria-hidden="true"><rect x="5.5" y="5.5" width="8" height="8" rx="1.5" /><path d="M10.5 5.5V3.8c0-.7-.6-1.3-1.3-1.3H3.8c-.7 0-1.3.6-1.3 1.3v5.4c0 .7.6 1.3 1.3 1.3h1.7" /></svg>{/if}</button></span>{/if}
          {#if task.slot_name}<span>slot {task.slot_name}</span>{:else if !task.done_at}<span title="Working at the clone root; the agent takes a worktree (EnterWorktree) when it starts changing files">no worktree yet</span>{/if}
          {#if !linkedPr && task.pr_number}<span>PR {taskPrRef(task)}</span>{/if}
          {#if eff}
            <span class="settings" role="group" aria-label="Task settings (apply from the next turn)">
              {#each chipFields as f}
                {@const risk = f === 'permission_mode' ? modeRisk(eff[f].value, ui.options) : 'normal'}
                <button class="chip" class:auto={risk === 'auto'} class:danger={risk === 'dangerous'} class:own={eff[f].source === 'task'}
                  disabled={!!task.done_at} title={chipTitle(f, eff[f], ui.options, taskVendor ? { vendor: taskVendor, model: eff.model.value ?? task.model } : null)} onclick={() => openSettingsPicker(f, task.id)}>{chipText(f, eff[f], ui.options)}</button>
              {/each}
              {#if vendor}<span class="vendor" title="Runs on {VENDOR_LABEL[vendor]}'s agent backend. Switching vendor means a new task.">{VENDOR_LABEL[vendor]}</span>{/if}
              {#if onPlan}
                {@const on = task.auto_resume_on_limit !== false}
                <button class="chip resume" class:off={!on} class:own={task.auto_resume !== undefined} disabled={!!task.done_at} aria-pressed={on}
                  title={on ? 'Auto-resume is on: if a Pro/Max usage limit stops the agent, orochi tells it to continue once the window resets, even while you are away. Click to turn it off for this task.' : 'Auto-resume is off: a usage limit leaves this task stopped until you send a message. Click to turn it on.'}
                  onclick={() => setAutoResume(task.id, !on)}>{on ? 'auto-resume' : 'no auto-resume'}</button>
              {/if}
            </span>
          {/if}
        </div>
        {#if hs?.detail}<div class="detail" title={hs.detail}>{hs.detail}</div>{/if}
      </div>
    </div>
    <div class="tabs" role="tablist">
      {#each tabs as [id, label, key]}
        <button role="tab" aria-selected={ui.tab === id} class="ghost" class:active={ui.tab === id} onclick={() => setTab(id)}>
          {label}{#if id === 'diff' && pendingCount > 0} <span class="badge" title="{pendingCount} pending comment{pendingCount === 1 ? '' : 's'}">{pendingCount}</span>{/if}{#if id === 'report' && reportPending > 0} <span class="badge send" title="{reportPending} response{reportPending === 1 ? '' : 's'} or comment{reportPending === 1 ? '' : 's'} not sent yet">{reportPending}</span>{:else if id === 'report' && reportAwaiting > 0} <span class="badge awaits" title="{reportAwaiting} item{reportAwaiting === 1 ? '' : 's'} want your view">{reportAwaiting}</span>{/if} <kbd>{key}</kbd>
        </button>
      {/each}
    </div>
    <div class="body">
      {#if ui.tab === 'transcript'}
        {#if ui.agent}
          {#key task.id}<SubagentView {task} agent={ui.agent} />{/key}
        {:else}
          {#key task.id}<div class="withTodos"><Transcript {task} /><TodoPanel {task} /></div>{/key}
        {/if}
      {:else if ui.tab === 'diff'}
        {#if task.starting === 'worktree'}
          <div class="state" role="status">Worktree is still being prepared</div>
        {:else}
          {#key task.id}<DiffView {task} />{/key}
        {/if}
      {:else if ui.tab === 'report'}
        {#key task.id}<div class="reportWrap"><ReportView {task} /></div>{/key}
      {:else if ui.tab === 'terminal'}
        {#if !terminalAllowed()}
          <div class="state">{task.done_at ? 'This task is finished; its terminal was closed.' : 'The terminal is not available to this client.'}</div>
        {:else if task.starting === 'worktree'}
          <div class="state" role="status">Worktree is still being prepared</div>
        {:else}
          {#key task.id}<TerminalView {task} />{/key}
        {/if}
      {:else if linkedPr}
        {#if task.kind !== 'review'}<RelatedBranches {task} />{/if}
        {#key `${task.id}|${linkedPr.forge}/${linkedPr.owner}/${linkedPr.repo}#${linkedPr.number}`}
          <svelte:boundary onerror={(e) => console.error('PR tab failed to render', e)}>
            <PrDetail ref={{ forge: linkedPr.forge, owner: linkedPr.owner, repo: linkedPr.repo, number: linkedPr.number }} embedded />
            {#snippet failed(error, reset)}
              <div class="state crash">
                <p>This pull request could not be displayed.</p>
                <pre class="mono">{error instanceof Error ? (error.stack ?? error.message) : String(error)}</pre>
                <button onclick={reset}>Retry</button>
              </div>
            {/snippet}
          </svelte:boundary>
        {/key}
      {:else}
        {#if task.kind !== 'review'}<RelatedBranches {task} />{/if}
        <div class="state">{ui.loaded ? 'No pull request is linked to this task.' : 'Loading pull request…'}</div>
      {/if}
    </div>
    {#key task.id}<CommentTray {task} />{/key}
  </div>
{/if}

<style>
  .wrap { display: flex; flex-direction: column; height: 100%; min-height: 0; background: var(--bg); box-shadow: inset 0 2px 0 transparent; }
  .wrap.focus { box-shadow: inset 0 2px 0 var(--accent); }
  .head { display: flex; align-items: center; gap: var(--sp-3); padding: var(--sp-2) var(--sp-4) var(--sp-1); background: var(--bg-elev); }
  .head.tall { align-items: flex-start; padding-bottom: var(--sp-2); }
  .back { display: none; font-size: 22px; padding: 0 var(--sp-2); line-height: 1; color: var(--accent); }
  .back svg { width: 24px; height: 24px; fill: none; stroke: currentColor; stroke-width: 2.2; stroke-linecap: round; stroke-linejoin: round; }
  .back.prback { font-size: var(--fs-sm); padding: var(--sp-1) var(--sp-3); text-align: left; align-self: flex-start; }
  .titles, .main { flex: 1; min-width: 0; }
  .r1 { display: flex; align-items: center; gap: var(--sp-4); }
  .title { flex: 1; min-width: 0; margin: 0; font-size: var(--fs-md); line-height: var(--lh-tight); font-weight: 600; letter-spacing: -0.005em; color: var(--fg-title); overflow-wrap: anywhere; }
  .title.editing { margin: -3px 0 -4px; }
  .rename { width: 100%; font: inherit; letter-spacing: inherit; line-height: inherit; padding: 2px 8px; margin-left: -9px; border-radius: var(--r); border: 1px solid var(--accent); background: var(--bg); color: var(--fg); box-shadow: 0 0 0 3px var(--accent-soft); outline: none; }
  .cluster { flex: none; display: flex; align-items: center; gap: var(--sp-3); }
  .meta { display: flex; align-items: center; flex-wrap: wrap; gap: 2px var(--sp-3); margin-top: 2px; color: var(--fg-dim); font-size: var(--fs-xs); min-width: 0; }
  .meta > span:not(.settings), .meta > .subchip { white-space: nowrap; }
  .meta > span + span::before, .meta > .subchip + span::before { content: '·'; margin-right: var(--sp-3); color: var(--fg-faint); }
  .branch > .mono { min-width: 4ch; max-width: 32ch; overflow: hidden; text-overflow: ellipsis; font-size: var(--fs-xs); }
  .stat { display: inline-flex; align-items: center; gap: 6px; color: var(--fg-title); font-weight: 600; }
  .dot { width: 7px; height: 7px; border-radius: 50%; background: var(--fg-faint); flex: none; }
  .dot.live { animation: subpulse 1.2s ease-in-out infinite; }
  .d-mine { background: var(--accent); box-shadow: 0 0 0 3px var(--accent-soft); }
  .d-warn { background: var(--warn); } .d-err { background: var(--err); } .d-ok { background: var(--ok); }
  .d-info { background: var(--accent); } .d-merged { background: var(--merged); }
  .detail { margin-top: 2px; font-size: var(--fs-xs); color: var(--fg-faint); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .branch { display: inline-flex; align-items: center; gap: 2px; min-width: 0; }
  .branch .copy { width: 20px; height: 20px; padding: 0; display: inline-grid; place-items: center; border: 0; border-radius: var(--r-sm); background: transparent; color: var(--fg-faint); cursor: pointer; opacity: 0.7; }
  .branch .copy:hover, .branch .copy:focus-visible { opacity: 1; color: var(--fg); background: var(--ctl); }
  .branch .copy.copied { opacity: 1; color: var(--ok); }
  .branch .copy svg { width: 13px; height: 13px; fill: none; stroke: currentColor; stroke-width: 1.4; stroke-linecap: round; stroke-linejoin: round; }
  .meta > .planchip { display: inline-flex; align-items: center; gap: 5px; font-size: var(--fs-xs); font-weight: 600; line-height: 18px; padding: 0 8px; border-radius: var(--r-pill); background: color-mix(in srgb, var(--cyan, var(--accent)) 16%, transparent); color: var(--cyan, var(--accent)); }
  .meta > .planchip::before { content: none !important; }
  .planchip svg { width: 11px; height: 11px; fill: none; stroke: currentColor; stroke-width: 1.8; stroke-linecap: round; }
  .subchip { display: inline-flex; align-items: center; gap: 6px; font-size: var(--fs-xs); font-weight: 600; line-height: 18px; padding: 0 8px; border-radius: var(--r-pill); border: 0; background: var(--accent-soft); color: var(--accent); }
  .limitchip { display: inline-flex; align-items: center; font-size: var(--fs-xs); font-weight: 600; line-height: 18px; padding: 0 8px; border-radius: var(--r-pill); background: var(--warn-soft); color: var(--warn); font-variant-numeric: tabular-nums; }
  .subchip:hover { background: color-mix(in srgb, var(--accent) 18%, var(--bg-elev)); }
  .subchip.on { background: var(--accent); color: var(--accent-fg); }
  .subchip i { width: 7px; height: 7px; border-radius: 50%; background: currentColor; animation: subpulse 1.2s ease-in-out infinite; }
  @keyframes subpulse { 50% { opacity: 0.3; } }
  @media (prefers-reduced-motion: reduce) { .subchip i, .dot.live { animation: none; } }
  .prchip {
    display: inline-flex; align-items: center; gap: 6px; min-width: 0;
    font-size: var(--fs-xs); background: var(--ctl);
    border: 0; border-radius: var(--r-pill); padding: 0 8px; line-height: 20px; cursor: pointer; text-decoration: none; color: inherit;
  }
  .done.busy { cursor: progress; opacity: 0.8; display: inline-flex; align-items: center; gap: 6px; }
  .spin { width: 10px; height: 10px; border: 2px solid currentColor; border-right-color: transparent; border-radius: 50%; animation: spin 0.7s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  .prchip:hover { background: var(--ctl-hover); }
  .prchip i { width: 7px; height: 7px; border-radius: 50%; background: var(--ok); flex: none; }
  .prchip.st-draft i { background: var(--fg-faint); }
  .prchip.st-merged i { background: var(--merged); }
  .prchip.st-closed i { background: var(--err); }
  .prchip .ref { font-weight: 600; flex: none; }
  .prchip .go { color: var(--fg-dim); flex: none; }
  /* settings: quiet inline text; each opens its picker */
  .settings { display: inline-flex; gap: var(--sp-2); }
  .settings::before { content: '·'; margin-right: var(--sp-1); color: var(--fg-faint); }
  .chip { border: 0; background: transparent; font: inherit; padding: 0 2px; border-radius: 3px; color: var(--fg-dim); white-space: nowrap; }
  .chip:hover:not(:disabled) { color: var(--fg-title); background: var(--ctl-hover); }
  .chip:disabled { cursor: default; }
  .chip + .chip::before { content: '/'; margin-right: var(--sp-2); color: var(--fg-faint); }
  .chip.own { color: var(--fg); }
  .vendor { color: var(--fg-faint); font-size: var(--fs-xs); border: 1px solid var(--border, currentColor); border-radius: 8px; padding: 0 5px; margin-left: var(--sp-2); white-space: nowrap; }
  .chip.auto { color: var(--accent); font-weight: 600; }
  .chip.danger { color: var(--err); font-weight: 700; }
  .chip.resume.off { color: var(--fg-faint); }
  .toggle, .usageNarrow { display: none; }
  .actions { display: flex; gap: var(--sp-2); align-items: center; }
  .actions button.done { background: var(--ok-soft); color: var(--ok); }
  .actions button.done:hover { background: color-mix(in srgb, var(--ok) 24%, transparent); }
  .tabs { display: flex; gap: var(--sp-1); padding: 0 var(--sp-3); background: var(--bg-elev); box-shadow: 0 1px 0 var(--border); }
  .tabs button { background: transparent; border-radius: var(--r) var(--r) 0 0; padding: 3px 12px; font-size: var(--fs-sm); color: var(--fg-dim); border-bottom: 2px solid transparent; font-weight: 500; }
  .tabs button:hover { color: var(--fg-title); background: var(--ctl); }
  .tabs button.active { color: var(--fg-title); border-bottom-color: var(--accent); font-weight: 650; }
  .tabs kbd { opacity: 0.7; margin-left: 4px; }
  .badge { background: var(--warn-soft); color: var(--warn); border-radius: var(--r-pill); padding: 0 7px; font-size: var(--fs-xs); font-weight: 700; }
  .head:not(.tall) { border-bottom: 1px solid var(--border); }
  .body { flex: 1; min-height: 0; display: flex; flex-direction: column; }
  .badge.send { background: var(--accent-soft); color: var(--accent); }
  .reportWrap { flex: 1; min-height: 0; display: flex; flex-direction: column; }
  .withTodos { position: relative; flex: 1; min-height: 0; display: flex; }
  .withTodos > :global(:first-child) { flex: 1; min-width: 0; }
  .state { padding: var(--sp-5); color: var(--fg-dim); }
  .crash pre { white-space: pre-wrap; font-size: 12px; color: var(--err, var(--fg)); max-height: 40vh; overflow: auto; }
  .empty { height: 100%; display: flex; flex-direction: column; align-items: center; justify-content: center; color: var(--fg-dim); gap: var(--sp-1); text-align: center; padding: var(--sp-5); }
  .glyph { font-size: 34px; color: var(--border-strong); line-height: 1; margin-bottom: var(--sp-2); }
  .empty .lead { margin: 0; font-size: var(--fs-lg); color: var(--fg); font-weight: 600; }
  .empty .hint { margin: 0; color: var(--fg-faint); font-size: var(--fs-sm); }
  .placeholder { padding: var(--sp-5); color: var(--fg-dim); max-width: var(--measure); }
  @media (max-width: 800px) {
    /* A wide target (52x48) with a bold chevron, flush with the left edge (the head's own padding carries the safe-area inset). */
    .back { display: grid; place-items: center; box-sizing: border-box; width: 52px; height: 48px; min-width: 52px; margin: 0 calc(-1 * var(--sp-2)) 0 calc(-1 * var(--sp-3)); padding: 0; border-radius: var(--r); }
    .back:active { background: var(--ctl); }
    .back.prback { font-size: var(--fs-base); font-weight: 600; width: auto; min-width: 0; height: 44px; margin: 0; padding: 0 var(--sp-3); }
    .head { padding-left: max(var(--sp-3), env(safe-area-inset-left)); padding-right: max(var(--sp-3), env(safe-area-inset-right)); }
    .tabs { padding: 0; }
    .tabs button { min-height: 44px; font-size: var(--fs-base); }
    .actions button { min-height: 44px; }
    .head { padding-top: 0; padding-bottom: 0; }
    .head.tall { padding-bottom: 0; }
    .chip { position: relative; min-height: 44px; display: inline-flex; align-items: center; padding: 0 6px; }
    /* One scrollable line instead of a wrapped block: the transcript / diff below needs the height. */
    .meta { gap: 0 var(--sp-2); flex-wrap: nowrap; overflow-x: auto; scrollbar-width: none; margin-right: calc(-1 * var(--sp-3)); }
    .meta::-webkit-scrollbar { display: none; }
    .meta > :global(*) { flex: none; }
    .meta > span + span::before, .meta > .subchip + span::before { margin-right: var(--sp-2); }
    .settings { flex: none; }
    .meta > .settings::before { content: none; }
    .chip + .chip::before { margin-right: var(--sp-1); }
    .branch > .mono { max-width: 22ch; }
    .branch .copy { width: 32px; height: 32px; }
    /* Slim header: collapsed it is just back, one-line title and a toggle; the rest opens below. */
    .r1 { flex-wrap: wrap; align-items: center; gap: 0 var(--sp-1); }
    .title { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; overflow-wrap: normal; cursor: pointer; }
    .title.editing { white-space: normal; overflow: visible; }
    .toggle { display: inline-grid; place-items: center; min-width: 44px; min-height: 44px; padding: 0; margin: 0 calc(-1 * var(--sp-2)) 0 0; color: var(--fg-dim); }
    .toggle svg { width: 18px; height: 18px; fill: none; stroke: currentColor; stroke-width: 1.8; stroke-linecap: round; stroke-linejoin: round; transition: transform 0.15s; }
    .toggle.open svg { transform: rotate(180deg); }
    .cluster { display: contents; }
    .usageWide { display: none; }
    .usageNarrow { display: inline-flex; }
    .actions { flex-basis: 100%; }
    .head:not(.open) .cluster > :global(*), .head:not(.open) .meta, .head:not(.open) .detail { display: none; }
    .head.open .meta { flex-wrap: wrap; overflow: visible; margin-top: 0; gap: 2px var(--sp-2); }
    .head.open .detail { white-space: normal; }
    .head.open .prchip { margin: var(--sp-1) 0; }
    .tabs kbd { display: none; }
    .tabs button { flex: 1; }
  }
  @media (hover: none) and (pointer: coarse) {
    .actions button { min-height: 44px; }
  }
</style>
