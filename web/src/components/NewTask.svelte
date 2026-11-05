<script lang="ts">
  import { onMount } from 'svelte';
  import { addRepo, createTask, store, ui } from '../lib/app.svelte';
  import { fuzzyFilter } from '../lib/fuzzy';

  let step = $state<'repo' | 'prompt'>(ui.newTask.repoId ? 'prompt' : 'repo');
  let repoId = $state<string | null>(ui.newTask.repoId);
  let query = $state('');
  let sel = $state(0);
  let prompt = $state('');
  let title = $state('');
  let busy = $state(false);
  let qInput: HTMLInputElement | undefined = $state();
  let pInput: HTMLTextAreaElement | undefined = $state();

  const isUrl = $derived(/^(git@|https?:\/\/|ssh:\/\/)\S+/.test(query.trim()));
  const repos = $derived(fuzzyFilter(store.repos, query.trim(), (r) => `${r.full_name ?? ''} ${r.name}`));
  const repo = $derived(store.repos.find((r) => r.id === repoId));

  $effect(() => {
    repos;
    sel = 0;
  });
  onMount(() => (step === 'repo' ? qInput : pInput)?.focus());

  const close = () => (ui.newTask.open = false);

  async function pick(i: number) {
    if (isUrl && i === repos.length) {
      busy = true;
      const r = await addRepo(query.trim());
      busy = false;
      if (r) toPrompt(r.id);
      return;
    }
    const r = repos[i]?.item;
    if (r) toPrompt(r.id);
  }
  function toPrompt(id: string) {
    repoId = id;
    step = 'prompt';
    queueMicrotask(() => pInput?.focus());
  }
  function repoKey(e: KeyboardEvent) {
    const n = repos.length + (isUrl ? 1 : 0);
    if (e.key === 'Escape') close();
    else if (e.key === 'ArrowDown' || (e.ctrlKey && e.key === 'n')) { e.preventDefault(); sel = Math.min(n - 1, sel + 1); }
    else if (e.key === 'ArrowUp' || (e.ctrlKey && e.key === 'p')) { e.preventDefault(); sel = Math.max(0, sel - 1); }
    else if (e.key === 'Enter') { e.preventDefault(); void pick(sel); }
  }
  async function submit() {
    if (!repoId || !prompt.trim() || busy) return;
    busy = true;
    const t = await createTask(repoId, prompt.trim(), title.trim());
    busy = false;
    if (t) close();
  }
  function promptKey(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.preventDefault();
      if (ui.newTask.repoId) close();
      else { step = 'repo'; queueMicrotask(() => qInput?.focus()); }
    } else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      void submit();
    }
  }
</script>

<div class="overlay" role="presentation" onmousedown={(e) => { if (e.target === e.currentTarget) close(); }}>
  <div class="modal" role="dialog" aria-label="New task">
    {#if step === 'repo'}
      <div class="top"><span class="scope">New task · repo</span>
        <input bind:this={qInput} bind:value={query} onkeydown={repoKey} placeholder="Pick a repo, or paste a git URL to add one" spellcheck="false" autocomplete="off" />
      </div>
      <div class="list">
        {#each repos as r, i}
          <div class="item" role="option" tabindex="-1" aria-selected={i === sel} onmousemove={() => (sel = i)} onclick={() => pick(i)} onkeydown={() => {}}>
            <span class="label">{r.item.full_name ?? r.item.name}</span><span class="detail">{r.item.default_branch}</span>
          </div>
        {/each}
        {#if isUrl}
          <div class="item" role="option" tabindex="-1" aria-selected={sel === repos.length} onmousemove={() => (sel = repos.length)} onclick={() => pick(repos.length)} onkeydown={() => {}}>
            <span class="label">Add repo {query.trim()}</span><span class="detail">{busy ? 'cloning…' : 'clone + create pool'}</span>
          </div>
        {/if}
        {#if repos.length === 0 && !isUrl}
          <div class="none">{store.repos.length === 0 ? 'No repos registered. Paste a remote URL to add one.' : 'No matching repos.'}</div>
        {/if}
      </div>
    {:else}
      <div class="top"><span class="scope">New task · {repo?.full_name ?? repo?.name}</span></div>
      <div class="form">
        <input type="text" bind:value={title} placeholder="Title (optional, derived from the prompt)" />
        <textarea bind:this={pInput} bind:value={prompt} onkeydown={promptKey} rows="7" placeholder="What should the agent do?"></textarea>
        <div class="row end">
          <span class="hint"><kbd>esc</kbd> back · <kbd>⌃enter</kbd> create</span>
          <button onclick={close}>Cancel</button>
          <button class="primary" disabled={!prompt.trim() || busy} onclick={submit}>{busy ? 'Creating…' : 'Create task'}</button>
        </div>
      </div>
    {/if}
  </div>
</div>

<style>
  .top { display: flex; align-items: center; gap: 8px; padding: 8px 10px; border-bottom: 1px solid var(--border); }
  .scope { font-size: 11px; color: var(--accent); border: 1px solid var(--accent); border-radius: 9px; padding: 0 7px; white-space: nowrap; }
  .top input { flex: 1; border: 0; box-shadow: none !important; background: transparent; font-size: 14px; }
  .list { overflow-y: auto; padding: 4px; }
  .item { display: flex; gap: 10px; padding: 6px 8px; border-radius: 5px; cursor: pointer; }
  .item[aria-selected='true'] { background: var(--bg-sel); }
  .label { flex: 1; } .detail { color: var(--fg-faint); font-size: 11.5px; }
  .none { padding: 18px; color: var(--fg-faint); text-align: center; }
  .form { padding: 10px; display: flex; flex-direction: column; gap: 8px; }
  textarea { resize: vertical; min-height: 120px; }
  .hint { flex: 1; color: var(--fg-faint); font-size: 11.5px; }
  .row.end { margin-top: 0; }
</style>
