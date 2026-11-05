<script lang="ts">
  import { currentTask, draftOpenPr, draftPush, interrupt, markDone, archiveTask, unarchiveTask, requestDelete, openSettingsPicker, pendingComments, prForTask, setTab, ui } from '../lib/app.svelte';
  import StateBadge from './StateBadge.svelte';
  import { chipText, chipTitle, effectiveOf, modeRisk, type SettingField } from '../lib/taskSettings';
  import Transcript from './Transcript.svelte';
  import DiffView from './DiffView.svelte';
  import CommentTray from './CommentTray.svelte';
  import PrDetail from './PrDetail.svelte';
  import DraftDetail from './DraftDetail.svelte';
  import RulesView from './RulesView.svelte';

  const task = $derived(currentTask());
  const pendingCount = $derived(task ? pendingComments(task.id).length : 0);
  const linkedPr = $derived(task ? prForTask(task.id) : null);
  const eff = $derived(task ? effectiveOf(task, ui.options) : null);
  const chipFields: SettingField[] = ['permission_mode', 'model', 'effort'];
  const tabs = [['transcript', 'Transcript', '1'], ['diff', 'Diff', '2'], ['pr', 'PR', '3']] as const;
</script>

{#if ui.rulesOpen}
  <div class="wrap" class:focus={ui.focus === 'pane'}>
    <div class="head">
      <button class="ghost back" onclick={() => { ui.mobilePane = false; ui.focus = 'list'; }} aria-label="Back to list">‹</button>
      <div class="titles"><div class="title">Rules</div><div class="sub"><span>rules.toml</span></div></div>
    </div>
    <div class="body"><RulesView /></div>
  </div>
{:else if ui.draftId}
  <div class="wrap" class:focus={ui.focus === 'pane'}>
    <div class="head">
      <button class="ghost back" onclick={() => { ui.mobilePane = false; ui.focus = 'list'; }} aria-label="Back to list">‹</button>
      <div class="titles"><div class="title">Draft</div><div class="sub"><span>needs your approval</span></div></div>
    </div>
    <div class="body">{#key ui.draftId}<DraftDetail id={ui.draftId} />{/key}</div>
  </div>
{:else if ui.prRef}
  <div class="wrap" class:focus={ui.focus === 'pane'}>
    <div class="head">
      <button class="ghost back" onclick={() => { ui.mobilePane = false; ui.focus = 'list'; }} aria-label="Back to list">‹</button>
      <div class="titles"><div class="title">Pull request</div><div class="sub"><span class="mono">{ui.prRef.owner}/{ui.prRef.repo}#{ui.prRef.number}</span></div></div>
    </div>
    <div class="body">{#key `${ui.prRef.forge}/${ui.prRef.owner}/${ui.prRef.repo}#${ui.prRef.number}`}<PrDetail ref={ui.prRef} />{/key}</div>
  </div>
{:else if !task}
  <div class="empty">
    <p>Select a task, or press <kbd>n</kbd> to start one.</p>
    <p class="dim"><kbd>⌘K</kbd> command palette · <kbd>?</kbd> keybindings</p>
  </div>
{:else}
  <div class="wrap" class:focus={ui.focus === 'pane'}>
    <div class="head">
      <button class="ghost back" onclick={() => { ui.mobilePane = false; ui.focus = 'list'; }} aria-label="Back to list">‹</button>
      <div class="titles">
        <div class="title">{task.title}</div>
        <div class="sub">
          <span>{task.repo_name}</span>
          {#if task.branch}<span class="mono">{task.branch}</span>{/if}
          {#if task.slot_name}<span>slot {task.slot_name}</span>{/if}
          {#if task.pr_number}<span>PR #{task.pr_number}</span>{/if}
        </div>
      </div>
      {#if eff}
        <div class="chips">
          {#each chipFields as f}
            {@const risk = f === 'permission_mode' ? modeRisk(eff[f].value, ui.options) : 'normal'}
            <button class="chip" class:auto={risk === 'auto'} class:danger={risk === 'dangerous'} class:own={eff[f].source === 'task'}
              disabled={!!task.done_at} title={chipTitle(f, eff[f])} onclick={() => openSettingsPicker(f, task.id)}>{chipText(f, eff[f], ui.options)}</button>
          {/each}
        </div>
      {/if}
      <div class="badges">{#if task.archived_at}<span class="donechip">archived</span>{:else if task.done_at}<span class="donechip">done</span>{:else}<StateBadge state={task.agent_state} turn={task.turn} />{/if}</div>
      <div class="actions">
        {#if !task.done_at}
          {#if task.agent_state === 'running'}
            <button class="danger" onclick={() => interrupt(task.id)} title="Interrupt (ctrl-c)">Interrupt</button>
          {/if}
          <button class="ghost" onclick={() => draftPush(task.id)} title="Draft a push of this branch (:push)">Push…</button>
          <button class="ghost" onclick={() => draftOpenPr(task.id)} title="Draft a pull request (:pr open)">Open PR…</button>
          <button class="ghost" onclick={() => markDone(task.id)} title="Mark done (D)">Done</button>
        {:else}
          {#if task.archived_at}
            <button class="ghost" onclick={() => unarchiveTask(task.id)} title="Unarchive (U)">Unarchive</button>
          {:else}
            <button class="ghost" onclick={() => archiveTask(task.id)} title="Archive (A)">Archive</button>
          {/if}
          <button class="danger" onclick={() => requestDelete(task.id)} title="Delete permanently (X)">Delete…</button>
        {/if}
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
        {#key task.id}<DiffView {task} />{/key}
      {:else}
        {#if linkedPr}
          {#key task.id}<PrDetail ref={linkedPr} />{/key}
        {:else}
          <div class="placeholder">
            <h3>Pull request</h3>
            {#if task.pr_number}<p>PR #{task.pr_number} is linked to this task, but the forge has not reported it yet.</p>
            {:else}<p>No pull request is linked to this task.</p>{/if}
          </div>
        {/if}
      {/if}
    </div>
    {#key task.id}<CommentTray {task} />{/key}
  </div>
{/if}

<style>
  .wrap { display: flex; flex-direction: column; height: 100%; min-height: 0; background: var(--bg); }
  .head { display: flex; align-items: center; gap: 10px; padding: 8px 12px; border-bottom: 1px solid var(--border); background: var(--bg-elev); }
  .back { display: none; font-size: 20px; padding: 0 8px; }
  .titles { flex: 1; min-width: 0; }
  .title { font-weight: 650; font-size: 14px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .sub { display: flex; gap: 10px; color: var(--fg-dim); font-size: 11.5px; overflow: hidden; white-space: nowrap; }
  .donechip { font-size: 11px; color: var(--fg-dim); border: 1px solid var(--border); border-radius: 8px; padding: 0 8px; }
  .badges { display: flex; gap: 5px; }
  .chips { display: flex; gap: 4px; }
  .chip { font-size: 11px; padding: 0 8px; border-radius: 9px; background: transparent; border: 1px solid var(--border); color: var(--fg-dim); white-space: nowrap; }
  .chip.own { color: var(--fg); border-color: var(--border-strong); }
  .chip.auto { color: var(--accent-fg); background: var(--accent); border-color: var(--accent); font-weight: 600; }
  .chip.danger { color: #fff; background: var(--err); border-color: var(--err); font-weight: 700; }
  .actions { display: flex; gap: 6px; }
  .tabs { display: flex; gap: 2px; padding: 4px 10px 0; border-bottom: 1px solid var(--border); background: var(--bg-elev); }
  .tabs button { border-radius: 5px 5px 0 0; padding: 4px 12px; color: var(--fg-dim); border-bottom: 2px solid transparent; }
  .tabs button.active { color: var(--fg); border-bottom-color: var(--accent); font-weight: 600; }
  .badge { background: var(--warn); color: #fff; border-radius: 9px; padding: 0 6px; font-size: 10.5px; font-weight: 700; }
  .body { flex: 1; min-height: 0; display: flex; flex-direction: column; }
  .empty { height: 100%; display: flex; flex-direction: column; align-items: center; justify-content: center; color: var(--fg-dim); }
  .dim { color: var(--fg-faint); }
  .placeholder { padding: 28px; color: var(--fg-dim); }
  .placeholder h3 { margin: 0 0 8px; color: var(--fg); }
  @media (max-width: 800px) {
    .back { display: block; }
    .badges { display: none; }
    .chips { display: none; }
    .tabs kbd { display: none; }
    .tabs button { flex: 1; }
  }
</style>
