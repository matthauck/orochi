<script lang="ts">
  import { onMount } from 'svelte';
  import TrustNote from './TrustNote.svelte';
  import { addRepo, api, discoverRepos, moveRepo, planRepoMove, refreshRepos, removeRepo, renameRepo, startNewTask, store, toast, ui } from '../lib/app.svelte';
  import { cloneText } from '../lib/repoclone';
  import { removeWithTasks, repoRows, slotText } from '../lib/repos';
  import type { Slot } from '../lib/types';
  import CloneChip from './CloneChip.svelte';

  const rows = $derived(repoRows(store.repos, Object.values(store.tasks), Object.values(store.prs)));

  let adding = $state(false);
  let url = $state('');
  let busy = $state(false);
  let urlInput: HTMLInputElement | undefined = $state();
  let discovering = $state(false);

  // Agent rules (`.orochi/AGENTS.md`): my instructions for every agent in a repo.
  let rulesId: string | null = $state(null);
  let rulesText = $state('');
  let rulesSaved = $state('');
  let rulesPath = $state('');
  let rulesRevision = $state('');
  let rulesBusy = $state(false);
  async function openRules(id: string) {
    if (rulesId === id) {
      rulesId = null;
      return;
    }
    try {
      const r = await api.getAgentRules(id);
      rulesText = r.text;
      rulesSaved = r.text;
      rulesPath = r.path;
      rulesRevision = r.revision;
      rulesId = id;
    } catch (e) {
      toast(`Could not load the repo's agent rules: ${String(e)}`, 'error');
    }
  }
  async function saveRules() {
    if (!rulesId || rulesBusy) return;
    rulesBusy = true;
    try {
      // Names the revision loaded, so an agent's edit since is not silently overwritten.
      const r = await api.putAgentRules(rulesId, rulesText, rulesRevision);
      rulesText = r.text;
      rulesRevision = r.revision;
      rulesSaved = r.text;
      toast('Agent rules saved; new and resumed sessions get them');
      rulesId = null;
    } catch (e) {
      toast(`Saving the agent rules failed: ${String(e)}`, 'error');
    } finally {
      rulesBusy = false;
    }
  }

  async function submit() {
    const u = url.trim();
    if (!u || busy) return;
    busy = true;
    const r = await addRepo(u);
    busy = false;
    if (r) {
      url = '';
      adding = false;
    }
  }
  function startAdd() {
    adding = true;
    queueMicrotask(() => urlInput?.focus());
  }
  // Inline confirmation of a Remove: which repo, and the daemon's reason when only archived
  // tasks stand in the way (removing then deletes them), which asks once more about those with
  // the files choice already made.
  let confirming = $state<string | null>(null);
  let needsForce = $state<string | null>(null);
  let withFiles = $state(false);
  let removing = $state(false);
  function askRemove(id: string) {
    confirming = id;
    needsForce = null;
  }
  async function doRemove(id: string, delete_files: boolean) {
    removing = true;
    withFiles = delete_files;
    const r = await removeRepo(id, { delete_files, force: needsForce !== null });
    removing = false;
    if (r.ok) confirming = null;
    else if (r.needsForce) needsForce = r.needsForce;
    else confirming = null;
  }

  // Inline Move form: prefilled with where `repos_layout` puts the repo (a dry run).
  let movingId = $state<string | null>(null);
  let movePath = $state('');
  let moveBusy = $state(false);
  async function askMove(id: string, current: string) {
    confirming = null;
    renamingId = null;
    movingId = id;
    movePath = current;
    const planned = await planRepoMove(id);
    if (movingId === id && planned) movePath = planned;
  }
  async function doMove(id: string) {
    const p = movePath.trim();
    if (!p || moveBusy) return;
    moveBusy = true;
    const ok = await moveRepo(id, p);
    moveBusy = false;
    if (ok) movingId = null;
  }

  // Inline Rename form: the remote's new URL, for a repo renamed or moved on its host.
  let renamingId = $state<string | null>(null);
  let renameUrl = $state('');
  let renameBusy = $state(false);
  function askRename(id: string, current: string) {
    confirming = null;
    movingId = null;
    renamingId = id;
    renameUrl = current;
  }
  async function doRename(id: string) {
    const u = renameUrl.trim();
    if (!u || renameBusy) return;
    renameBusy = true;
    const r = await renameRepo(id, u);
    renameBusy = false;
    if (!r) return;
    renamingId = null;
    // The directory still has the old name: offer the move when the new one puts it elsewhere.
    const planned = await planRepoMove(id);
    if (planned && planned !== r.root_path && !movingId && !renamingId && !confirming) {
      movingId = id;
      movePath = planned;
    }
  }

  async function discover() {
    discovering = true;
    await discoverRepos();
    discovering = false;
  }

  // Slots (leased / total) for repos that are ready; refetched when a task takes or gives up a slot.
  let slots = $state<Record<string, Slot[]>>({});
  const sig = $derived(
    store.repos.filter((r) => !r.clone).map((r) => r.id).join(',') + '|' + Object.values(store.tasks).filter((t) => t.slot_id).length,
  );
  $effect(() => {
    sig;
    for (const r of store.repos) {
      if (r.clone) continue;
      api.listSlots(r.id).then((s) => (slots[r.id] = s)).catch(() => {});
    }
  });
  // `repo.add` (space a on this page, or the palette) asks for the add input; also honoured when it was set before mounting.
  $effect(() => {
    if (ui.reposAdd) {
      ui.reposAdd = false;
      startAdd();
    }
  });
  onMount(() => void refreshRepos());
</script>

<div class="repos" data-scroll>
  <header>
    <h2>Repos</h2>
    <span class="grow"></span>
    <button class="ghost" disabled={discovering} onclick={() => void discover()} title="Import bare repos already on disk">Discover</button>
    <button onclick={startAdd}>Add repo</button>
  </header>
  {#if adding}
    <form class="add" onsubmit={(e) => { e.preventDefault(); void submit(); }}>
      <input bind:this={urlInput} bind:value={url} placeholder="git URL, e.g. git@github.com:owner/repo.git" spellcheck="false" autocomplete="off"
        onkeydown={(e) => { if (e.key === 'Escape') { e.stopPropagation(); adding = false; } }} />
      <button type="submit" disabled={busy || !url.trim()}>Add</button>
      <button type="button" class="ghost" onclick={() => (adding = false)}>Cancel</button>
    </form>
    <TrustNote />
    <p class="dim">The daemon registers it at once and clones in the background.</p>
  {/if}

  {#each rows as r (r.repo.id)}
    {@const failed = r.repo.clone?.state === 'failed'}
    {@const cloning = r.repo.clone?.state === 'cloning'}
    <div class="repo" class:failed>
      <div class="main">
        <button class="open" disabled={failed} onclick={() => startNewTask(r.repo.id)} title={failed ? 'The clone failed' : 'New task in this repo'}>
          <strong>{r.label}</strong>
        </button>
        <span class="dim mono">{r.host}</span>
        <span class="grow"></span>
        {#if cloning}
          <CloneChip repo={r.repo} />
        {:else if failed}
          <button class="ghost" onclick={() => void addRepo(r.repo.remote_url)}>Retry</button>
          <button class="ghost danger" onclick={() => askRemove(r.repo.id)}>Remove</button>
        {:else}
          <button class="ghost" aria-expanded={rulesId === r.repo.id} onclick={() => void openRules(r.repo.id)} title="Your own instructions for every agent in this repo (kept by orochi, outside the repo)">Rules…</button>
          <button class="ghost" onclick={() => askRename(r.repo.id, r.repo.remote_url)} title="Its remote was renamed or moved: point it at the new URL, keeping tasks and worktrees">Rename…</button>
          <button class="ghost" onclick={() => void askMove(r.repo.id, r.repo.root_path)} title="Move its clone to another directory under repos_root">Move…</button>
          <button class="ghost danger" onclick={() => { movingId = null; renamingId = null; askRemove(r.repo.id); }} title="Unregister this repo">Remove</button>
        {/if}
      </div>
      {#if confirming === r.repo.id}
        <div class="confirm" role="alertdialog" aria-label="Remove {r.label}">
          {#if needsForce}
            <span>{removeWithTasks(r.label, r.repo.root_path, needsForce, withFiles).text}</span>
          {:else if r.openTasks > 0}
            <span>{r.openTasks} open task{r.openTasks === 1 ? '' : 's'}: archive or delete {r.openTasks === 1 ? 'it' : 'them'} first.</span>
          {:else}
            <span>Remove {r.label} from orochi? Its clone stays on disk unless you delete it.</span>
          {/if}
          <span class="grow"></span>
          {#if needsForce}
            <button class="danger" disabled={removing} onclick={() => void doRemove(r.repo.id, withFiles)}>{removeWithTasks(r.label, r.repo.root_path, needsForce, withFiles).button}</button>
          {:else}
            <button class="danger" disabled={removing} onclick={() => void doRemove(r.repo.id, false)}>{failed ? 'Remove' : 'Remove, keep files'}</button>
            {#if !failed}
              <button class="ghost danger" disabled={removing} onclick={() => void doRemove(r.repo.id, true)} title="Also delete {r.repo.root_path}">Remove and delete files</button>
            {/if}
          {/if}
          <button class="ghost" onclick={() => (confirming = null)}>Cancel</button>
        </div>
      {/if}
      {#if rulesId === r.repo.id}
        <form class="rules" aria-label="Agent rules for {r.label}" onsubmit={(e) => { e.preventDefault(); void saveRules(); }}>
          <label for="rules-{r.repo.id}" class="dim">Rules for every agent in {r.label}, added to its system prompt like an AGENTS.md (markdown). Saved in <span class="mono">{rulesPath}</span>, outside the repo; running sessions keep the rules they started with.</label>
          <textarea id="rules-{r.repo.id}" class="mono" rows="8" bind:value={rulesText} spellcheck="false"
            placeholder="e.g. Run `make lint` before pushing. Never touch the generated/ dir."
            onkeydown={(e) => {
              if (e.key === 'Escape') { e.stopPropagation(); rulesId = null; }
              else if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) { e.preventDefault(); void saveRules(); }
            }}></textarea>
          <div class="rbtns">
            <button type="submit" disabled={rulesBusy || rulesText === rulesSaved}>Save <kbd>⌘↵</kbd></button>
            <button type="button" class="ghost" onclick={() => (rulesId = null)}>Cancel</button>
          </div>
        </form>
      {/if}
      {#if renamingId === r.repo.id}
        <form class="confirm" aria-label="Rename {r.label}" onsubmit={(e) => { e.preventDefault(); void doRename(r.repo.id); }}>
          <span>New git URL</span>
          <!-- svelte-ignore a11y_autofocus -->
          <input class="mono move" bind:value={renameUrl} autofocus spellcheck="false" autocomplete="off" autocapitalize="off"
            onkeydown={(e) => { if (e.key === 'Escape') { e.stopPropagation(); renamingId = null; } }} />
          <button type="submit" disabled={renameBusy || !renameUrl.trim() || renameUrl.trim() === r.repo.remote_url}>{renameBusy ? 'Checking…' : 'Rename'}</button>
          <button type="button" class="ghost" onclick={() => (renamingId = null)}>Cancel</button>
          <span class="dim">Tasks and worktrees stay as they are.</span>
        </form>
      {/if}
      {#if movingId === r.repo.id}
        <form class="confirm" aria-label="Move {r.label}" onsubmit={(e) => { e.preventDefault(); void doMove(r.repo.id); }}>
          <span>Move to</span>
          <input class="mono move" bind:value={movePath} spellcheck="false" autocomplete="off" title="Default: where repos_layout puts it"
            onkeydown={(e) => { if (e.key === 'Escape') { e.stopPropagation(); movingId = null; } }} />
          <button type="submit" disabled={moveBusy || !movePath.trim() || movePath.trim() === r.repo.root_path}>Move</button>
          <button type="button" class="ghost" onclick={() => (movingId = null)}>Cancel</button>
          <span class="dim">from <span class="mono">{r.repo.root_path}</span>; refused while one of its sessions is at work.</span>
        </form>
      {/if}
      {#if failed}
        <div class="err" role="alert">{cloneText(r.repo.clone)}: {r.repo.clone?.error ?? 'unknown error'}</div>
      {:else}
        <div class="stats dim">
          <span>branch <span class="mono">{r.repo.default_branch}</span></span>
          <span>slots {slotText(slots[r.repo.id]) ?? (cloning ? 'pending' : '…')}</span>
          <span>{r.openTasks} open task{r.openTasks === 1 ? '' : 's'}</span>
          <span>{r.openPrs} open PR{r.openPrs === 1 ? '' : 's'}</span>
        </div>
      {/if}
    </div>
  {:else}
    <p class="dim">{ui.loaded ? 'No repos yet. Add one by URL, or Discover repos already on disk.' : 'Loading…'}</p>
  {/each}
</div>

<style>
  .repos { flex: 1; overflow-y: auto; padding: 14px 18px 40px; min-height: 0; }
  header { display: flex; align-items: center; gap: 8px; }
  h2 { margin: 0; font-size: var(--fs-md); }
  .grow { flex: 1; }
  .dim { color: var(--fg-faint); font-size: var(--fs-xs); }
  .add { display: flex; gap: 8px; margin: 10px 0 4px; }
  .add input { flex: 1; min-width: 0; }
  .repo { border: 1px solid transparent; border-radius: var(--r-lg); padding: 8px 10px; margin: 8px 0; background: var(--bg-elev); }
  .repo.failed { border-color: color-mix(in srgb, var(--err) 50%, transparent); }
  .main { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 10px; }
  .open { overflow-wrap: anywhere; background: none; border: 0; padding: 0; cursor: pointer; color: inherit; text-align: left; }
  .open:disabled { cursor: default; }
  .open:hover:not(:disabled) strong { text-decoration: underline; }
  .stats { margin-top: 4px; display: flex; gap: 14px; flex-wrap: wrap; }
  .err { color: var(--err); font-size: var(--fs-sm); margin-top: 4px; }
  .danger { color: var(--err); }
  .move { flex: 1; min-width: 12em; }
  .rules { display: grid; gap: 6px; margin-top: 8px; }
  .rules textarea { width: 100%; box-sizing: border-box; resize: vertical; font-size: var(--fs-sm); }
  .rbtns { display: flex; gap: 8px; }
  @media (max-width: 800px) {
    .repos { padding: var(--sp-3) var(--sp-3) calc(40px + env(safe-area-inset-bottom)); overflow-x: hidden; }
    .add { flex-wrap: wrap; }
    .add input { flex: 1 1 100%; min-height: 44px; }
    .add button { flex: 1; }
    .open { min-height: 44px; padding: 0 var(--sp-1); flex: 1 1 60%; }
    .main .grow { display: none; }
    .main > :global(button) { flex: 1 1 auto; }
    .move { min-height: 44px; min-width: 0; flex: 1 1 100%; }
    .confirm { flex-direction: column; align-items: stretch; }
    .confirm button { width: 100%; }
    .confirm { text-align: left; }
    .confirm input.move { width: 100%; box-sizing: border-box; }
    .main > :global(button), .main :global(.chip) { flex: 1 1 40%; }
    .confirm .grow { display: none; }
    .confirm .mono, .err, .stats { overflow-wrap: anywhere; }
  }
  .confirm { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; margin-top: 6px; font-size: var(--fs-sm); }
</style>
