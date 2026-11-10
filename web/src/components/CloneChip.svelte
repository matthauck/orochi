<script lang="ts">
  import { startNewTask, store } from '../lib/app.svelte';
  import { cloneText, cloningRepos, repoLabel } from '../lib/repoclone';
  import type { Repo } from '../lib/types';

  /** With `repo`: an inline live status for that one repo (Repos page); without: the header chip for every clone. */
  let { repo = undefined }: { repo?: Repo } = $props();

  // Background clones (daemon-side, so this survives reloads and shows clones started elsewhere).
  const repos = $derived(cloningRepos(store.repos));
  const first = $derived(repos[0]);
  const tip = $derived(repos.map((r) => `${repoLabel(r)}: ${cloneText(r.clone)}`).join('\n') + '\n\nClick to start a task (it waits for the clone)');
</script>

{#if repo}
  {#if repo.clone?.state === 'cloning'}
    <span class="inline" title={cloneText(repo.clone) ?? ''}><span class="spin" aria-hidden="true"></span>{cloneText(repo.clone)}</span>
  {/if}
{:else if first}
  <button class="cc ghost" title={tip} onclick={() => startNewTask(first.id)} aria-label="Repos cloning: {tip}">
    <span class="spin" aria-hidden="true"></span>
    <span class="name">{repoLabel(first)}</span>
    <span class="hide-sm">{first.clone?.percent != null ? `${first.clone.percent}%` : 'cloning'}</span>
    {#if repos.length > 1}<span class="n">+{repos.length - 1}</span>{/if}
  </button>
{/if}

<style>
  .cc { display: inline-flex; align-items: center; gap: 6px; font-size: var(--fs-xs); color: var(--fg-dim); padding: 0 6px; max-width: 260px; }
  .inline { display: inline-flex; align-items: center; gap: 6px; font-size: var(--fs-xs); color: var(--fg-dim); }
  .name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .spin { width: 10px; height: 10px; flex: none; border: 2px solid var(--accent); border-right-color: transparent; border-radius: 50%; animation: rot 0.9s linear infinite; }
  .n { background: var(--accent-soft); color: var(--accent); border-radius: 8px; padding: 0 5px; }
  @keyframes rot { to { transform: rotate(360deg); } }
  @media (max-width: 800px) { .hide-sm { display: none; } }
</style>
