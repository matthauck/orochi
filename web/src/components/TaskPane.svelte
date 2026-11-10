<script lang="ts">
  import { keyHint } from '../lib/commands';
  import { isQuestionTool } from '../lib/questions';
  import { cancelRename, closePane, renameTask, currentTask, interrupt, archiveTask, unarchiveTask, requestDelete, openSettingsPicker, finishing, pendingComments, prForTask, prLabel, setTab, store, ui } from '../lib/app.svelte';
  import StateBadge from './StateBadge.svelte';
  import UsageMeter from './UsageMeter.svelte';
  import { chipText, chipTitle, effectiveOf, modeRisk, type SettingField } from '../lib/taskSettings';
  import Transcript from './Transcript.svelte';
  import DiffView from './DiffView.svelte';
  import CommentTray from './CommentTray.svelte';
  import PrDetail from './PrDetail.svelte';
  import NotFound from './NotFound.svelte';
  import ReposView from './ReposView.svelte';
  import RulesView from './RulesView.svelte';
  import PrTable from './PrTable.svelte';
  import { tick } from 'svelte';
  import { subworkSummary } from '../lib/subwork';

  const task = $derived(currentTask());
  const pendingCount = $derived(task ? pendingComments(task.id).length : 0);
  const linkedPr = $derived(task ? prForTask(task.id) : null);
  const eff = $derived(task ? effectiveOf(task, ui.options) : null);
  const chipFields: SettingField[] = ['permission_mode', 'model', 'effort'];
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
  const subSummary = $derived(task ? subworkSummary(task.activity) : null);
  /** Jump to the running subagents / background tasks in the transcript. */
  async function showSubWork() {
    if (ui.tab !== 'transcript') {
      setTab('transcript');
      await tick();
    }
    const el = document.querySelector<HTMLElement>('[data-scroll] [data-subwork="running"]') ?? document.querySelector<HTMLElement>('[data-scroll] .activity');
    el?.scrollIntoView({ block: 'center', behavior: 'smooth' });
    el?.classList.add('flash');
    setTimeout(() => el?.classList.remove('flash'), 1400);
  }
  // The PR tab exists while the task has a linked PR (and while a deep link to it waits for the PR list).
  const tabs = $derived([
    ['transcript', 'Transcript', '1'], ['diff', 'Diff', '2'],
    ...(linkedPr || ui.tab === 'pr' ? [['pr', 'PR', '3'] as const] : []),
  ] as const);
  // Every pending prompt of this task is an AskUserQuestion: say "Has a question", not "Needs approval".
  const onlyQuestions = $derived.by(() => {
    const ps = Object.values(store.permissions).filter((p) => p.task_id === task?.id);
    return !!task && ps.length > 0 && ps.every((p) => isQuestionTool(p.tool));
  });
</script>

{#snippet head(title: string, sub: string, mono = false)}
  <div class="head">
    <button class="ghost back" onclick={closePane} aria-label="Back to list">‹</button>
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
{:else if ui.prRef}
  <div class="wrap" class:focus={ui.focus === 'pane'}>
    {@render head('Pull request', `${ui.prRef.owner}/${ui.prRef.repo}#${ui.prRef.number}`, true)}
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
    <p class="lead">Nothing open</p>
    <p class="hint">Pick something from the list, or press <kbd>n</kbd> to start a task.</p>
    <p class="hint"><kbd>⌘K</kbd> search and commands &nbsp; <kbd>?</kbd> keybindings</p>
  </div>
{:else}
  <div class="wrap" class:focus={ui.focus === 'pane'}>
    <div class="head tall">
      <button class="ghost back" onclick={closePane} aria-label="Back to list">‹</button>
      <div class="main">
        <div class="r1">
          {#if editing}
            <div class="title editing">
              <input class="rename" use:titleInput bind:value={draft} onkeydown={titleKey} onblur={(e) => void commit(e.currentTarget, 'blur')}
                maxlength="200" spellcheck="false" autocomplete="off" aria-label="Task title (Enter saves, Esc cancels)" />
            </div>
          {:else}
            <h1 class="title">{task.title}</h1>
          {/if}
          <div class="actions">
            {#if !task.done_at}
              {#if task.agent_state === 'running'}
                <button class="danger" onclick={() => interrupt(task.id)} title="Interrupt (ctrl-c)">Interrupt</button>
              {/if}
              <button class="done" class:busy={finishing[task.id]} disabled={finishing[task.id]} aria-busy={finishing[task.id]} onclick={() => archiveTask(task.id)} title="Stop the agent, free the worktree and archive this task ({keyHint('task.archive')})">{#if finishing[task.id]}<span class="spin" aria-hidden="true"></span>Archiving…{:else}Archive{/if}</button>
            {:else}
              {#if task.archived_at}
                <button onclick={() => unarchiveTask(task.id)} title="Unarchive">Unarchive</button>
              {:else}
                <button onclick={() => archiveTask(task.id)} title="Archive ({keyHint('task.archive')})">Archive</button>
              {/if}
              <button class="danger" onclick={() => requestDelete(task.id)} title="Delete permanently">Delete…</button>
            {/if}
          </div>
        </div>
        <div class="r2">
          <div class="status">{#if task.archived_at}<span class="donechip">Archived</span>{:else if task.done_at}<span class="donechip">Done</span>{:else}<StateBadge state={task.agent_state} turn={task.turn} question={onlyQuestions} status={task.agent_status} reason={task.agent_status_reason} kind={task.kind} ship={task.ship_state} starting={task.starting} />{/if}{#if subSummary && !task.done_at}<button class="subchip" onclick={showSubWork} title="Running now: {subSummary}. Click to show them in the transcript." aria-label="Running now: {subSummary}. Show in transcript"><i></i>{subSummary}</button>{/if}</div>
          <div class="sub">
            <span>{task.repo_name}</span>
            {#if task.branch}<span class="mono" title={task.branch}>{task.branch}</span>{/if}
            {#if task.slot_name}<span>slot {task.slot_name}</span>{:else if !task.done_at}<span title="Working at the clone root; the agent takes a worktree (EnterWorktree) when it starts changing files">no worktree yet</span>{/if}
            {#if !linkedPr && task.pr_number}<span>PR #{task.pr_number}</span>{/if}
          </div>
          {#if linkedPr}
            <a class="prchip st-{linkedPr.draft ? 'draft' : linkedPr.state}" href={linkedPr.html_url} target="_blank" rel="noopener"
              title="{task.kind === 'review' ? 'Reviewing' : 'Working on'} {prLabel(linkedPr)}: {linkedPr.title}. Open on the forge.">
              <i></i><span class="verb">{task.kind === 'review' ? 'Reviewing' : 'PR'}</span>
              <span class="ref">{linkedPr.repo}#{linkedPr.number}</span>
              {#if task.kind === 'review'}<span class="ptitle">{linkedPr.title}</span>{/if}
              <span class="go" aria-hidden="true">↗</span>
            </a>
          {/if}
          <UsageMeter usage={task.usage} />
          {#if eff}
            <div class="settings" role="group" aria-label="Task settings (apply from the next turn)">
              {#each chipFields as f}
                {@const risk = f === 'permission_mode' ? modeRisk(eff[f].value, ui.options) : 'normal'}
                <button class="chip" class:auto={risk === 'auto'} class:danger={risk === 'dangerous'} class:own={eff[f].source === 'task'}
                  disabled={!!task.done_at} title={chipTitle(f, eff[f])} onclick={() => openSettingsPicker(f, task.id)}>{chipText(f, eff[f], ui.options)}</button>
              {/each}
            </div>
          {/if}
        </div>
      </div>
    </div>
    <div class="tabs" role="tablist">
      {#each tabs as [id, label, key]}
        <button role="tab" aria-selected={ui.tab === id} class="ghost" class:active={ui.tab === id} onclick={() => setTab(id)}>
          {label}{#if id === 'diff' && pendingCount > 0} <span class="badge" title="{pendingCount} pending comment{pendingCount === 1 ? '' : 's'}">{pendingCount}</span>{/if} <kbd>{key}</kbd>
        </button>
      {/each}
    </div>
    <div class="body">
      {#if ui.tab === 'transcript'}
        {#key task.id}<Transcript {task} />{/key}
      {:else if ui.tab === 'diff'}
        {#if task.starting === 'worktree'}
          <div class="state" role="status">Worktree is still being prepared</div>
        {:else}
          {#key task.id}<DiffView {task} />{/key}
        {/if}
      {:else if linkedPr}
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
        <div class="state">{ui.loaded ? 'No pull request is linked to this task.' : 'Loading pull request…'}</div>
      {/if}
    </div>
    {#key task.id}<CommentTray {task} />{/key}
  </div>
{/if}

<style>
  .wrap { display: flex; flex-direction: column; height: 100%; min-height: 0; background: var(--bg); box-shadow: inset 0 2px 0 transparent; }
  .wrap.focus { box-shadow: inset 0 2px 0 var(--accent); }
  .head { display: flex; align-items: center; gap: var(--sp-3); padding: var(--sp-3) var(--sp-4) var(--sp-2); background: var(--bg-elev); }
  .head.tall { align-items: flex-start; padding-bottom: var(--sp-3); }
  .back { display: none; font-size: 22px; padding: 0 var(--sp-2); line-height: 1; }
  .titles, .main { flex: 1; min-width: 0; }
  .r1 { display: flex; align-items: flex-start; gap: var(--sp-4); }
  .title { flex: 1; min-width: 0; margin: 0; font-size: var(--fs-lg); line-height: var(--lh-tight); font-weight: 650; letter-spacing: -0.005em; overflow-wrap: anywhere; }
  .title.editing { margin: -3px 0 -4px; }
  .rename { width: 100%; font: inherit; letter-spacing: inherit; line-height: inherit; padding: 2px 8px; margin-left: -9px; border-radius: var(--r); border: 1px solid var(--accent); background: var(--bg); color: var(--fg); box-shadow: 0 0 0 3px var(--accent-soft); outline: none; }
  .r2 { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2) var(--sp-4); margin-top: var(--sp-2); }
  .status { display: flex; gap: var(--sp-1); align-items: center; flex-wrap: wrap; }
  .subchip { display: inline-flex; align-items: center; gap: 6px; font-size: var(--fs-xs); font-weight: 600; line-height: 20px; padding: 0 9px; border-radius: var(--r-pill); border: 1px solid color-mix(in srgb, var(--accent) 35%, var(--border)); background: var(--accent-soft); color: var(--accent); white-space: nowrap; }
  .subchip:hover { background: color-mix(in srgb, var(--accent) 18%, var(--bg-elev)); }
  .subchip i { width: 7px; height: 7px; border-radius: 50%; background: currentColor; animation: subpulse 1.2s ease-in-out infinite; }
  @keyframes subpulse { 50% { opacity: 0.3; } }
  @media (prefers-reduced-motion: reduce) { .subchip i { animation: none; } }
  .sub { display: flex; align-items: center; gap: var(--sp-3); color: var(--fg-dim); font-size: var(--fs-sm); flex: 1 1 260px; min-width: 0; overflow: hidden; }
  .sub span { white-space: nowrap; flex: none; }
  /* the branch is the one piece that gives way: it truncates instead of wrapping the row into a column */
  .sub span.mono { flex: 0 1 auto; min-width: 4ch; overflow: hidden; text-overflow: ellipsis; }
  .sub span + span::before { content: ''; display: inline-block; width: 3px; height: 3px; border-radius: 50%; background: var(--fg-faint); vertical-align: middle; margin-right: var(--sp-3); }
  .prchip {
    display: inline-flex; align-items: center; gap: 6px; max-width: min(46ch, 100%); min-width: 0;
    font: inherit; font-size: var(--fs-sm); color: var(--fg); background: var(--bg-sunk);
    border: 1px solid var(--border); border-radius: var(--r-pill); padding: 0 10px; line-height: 22px; cursor: pointer;
  }
  .prchip { text-decoration: none; color: inherit; }
  .done.busy { cursor: progress; opacity: 0.8; display: inline-flex; align-items: center; gap: 6px; }
  .spin { width: 10px; height: 10px; border: 2px solid currentColor; border-right-color: transparent; border-radius: 50%; animation: spin 0.7s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  .prchip:hover { border-color: var(--accent); }
  .prchip i { width: 7px; height: 7px; border-radius: 50%; background: var(--ok); flex: none; }
  .prchip.st-draft i { background: var(--fg-faint); }
  .prchip.st-merged i { background: var(--merged); }
  .prchip.st-closed i { background: var(--err); }
  .prchip .verb { color: var(--fg-dim); flex: none; }
  .prchip .ref { font-weight: 600; flex: none; }
  .prchip .ptitle { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; color: var(--fg-dim); }
  .prchip .go { color: var(--fg-dim); flex: none; }
  .donechip { font-size: var(--fs-xs); font-weight: 600; color: var(--fg-dim); background: var(--bg-sunk); border-radius: var(--r-pill); padding: 0 9px; line-height: 20px; }
  /* settings: one joined control, quieter than actions */
  .settings { flex: none; display: inline-flex; border: 1px solid var(--border-strong); border-radius: var(--r); overflow: hidden; background: var(--bg); }
  .chip { border: 0; border-radius: 0; background: transparent; font-size: var(--fs-xs); padding: 2px 10px; color: var(--fg-dim); white-space: nowrap; }
  .chip + .chip { border-left: 1px solid var(--border); }
  .chip.own { color: var(--fg); font-weight: 600; }
  .chip.auto { color: var(--accent-fg); background: var(--accent); font-weight: 600; }
  .chip.danger { color: var(--bg-elev); background: var(--err); font-weight: 700; }
  /* actions: real buttons, the finishing one tinted */
  .actions { display: flex; gap: var(--sp-2); flex: none; flex-wrap: wrap; justify-content: flex-end; }
  .actions button.done { border-color: color-mix(in srgb, var(--ok) 50%, var(--border-strong)); color: var(--ok); }
  .actions button.done:hover { background: var(--ok-soft); }
  .tabs { display: flex; gap: var(--sp-1); padding: 0 var(--sp-3); border-bottom: 1px solid var(--border); background: var(--bg-elev); }
  .tabs button { border-radius: var(--r) var(--r) 0 0; padding: 7px 14px; color: var(--fg-dim); border-bottom: 2px solid transparent; font-weight: 500; }
  .tabs button.active { color: var(--fg); border-bottom-color: var(--accent); font-weight: 650; }
  .tabs kbd { opacity: 0.7; margin-left: 4px; }
  .badge { background: var(--warn); color: var(--bg); border-radius: var(--r-pill); padding: 0 7px; font-size: var(--fs-xs); font-weight: 700; }
  .head:not(.tall) { border-bottom: 1px solid var(--border); }
  .body { flex: 1; min-height: 0; display: flex; flex-direction: column; }
  .state { padding: var(--sp-5); color: var(--fg-dim); }
  .crash pre { white-space: pre-wrap; font-size: 12px; color: var(--err, var(--fg)); max-height: 40vh; overflow: auto; }
  .empty { height: 100%; display: flex; flex-direction: column; align-items: center; justify-content: center; color: var(--fg-dim); gap: var(--sp-1); text-align: center; padding: var(--sp-5); }
  .glyph { font-size: 34px; color: var(--border-strong); line-height: 1; margin-bottom: var(--sp-2); }
  .empty .lead { margin: 0; font-size: var(--fs-lg); color: var(--fg); font-weight: 600; }
  .empty .hint { margin: 0; color: var(--fg-faint); font-size: var(--fs-sm); }
  .placeholder { padding: var(--sp-5); color: var(--fg-dim); max-width: var(--measure); }
  @media (max-width: 800px) {
    .back { display: block; }
    .r1 { flex-direction: column; gap: var(--sp-2); }
    .actions { justify-content: flex-start; }
    .settings { display: none; }
    .sub { flex-basis: 100%; order: 3; gap: var(--sp-1) var(--sp-3); }
    .tabs kbd { display: none; }
    .tabs button { flex: 1; }
  }
</style>
