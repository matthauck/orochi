<script lang="ts">
  // The task's related branches / PRs (read-only): every branch its worktree has had checked out,
  // with that branch's PR. The linked PR (shown below) follows the current branch.
  import { api } from '../lib/app.svelte';
  import { relatedRows, type BranchRow } from '../lib/branches';
  import { safeHref } from '../lib/format';
  import type { TaskView } from '../lib/types';

  let { task }: { task: TaskView } = $props();
  let rows = $state<BranchRow[]>([]);

  $effect(() => {
    // Refetch when the task's branch or link moves (relinked at a turn end).
    const id = task.id;
    void task.branch;
    void task.pr_number;
    let live = true;
    api.taskBranches(id).then(
      (bs) => { if (live) rows = relatedRows(bs); },
      () => { if (live) rows = []; },
    );
    return () => { live = false; };
  });
</script>

{#if rows.length}
  <section class="related" aria-label="Related branches and pull requests">
    <span class="lbl">Branches</span>
    {#each rows as r (r.branch)}
      <span class="row" class:cur={r.current} title={r.current ? 'Checked out in the worktree now' : 'Worked on earlier'}>
        <span class="mono br">{r.branch}</span>
        {#if r.prLabel}
          {#if r.url}
            <a class="pr st-{r.state}" href={safeHref(r.url)} target="_blank" rel="noopener" title={r.prTitle ?? ''}>{r.prLabel}{r.state ? ` · ${r.state}` : ''} ↗</a>
          {:else}
            <span class="pr">{r.prLabel}</span>
          {/if}
        {:else}
          <span class="none">no PR</span>
        {/if}
      </span>
    {/each}
  </section>
{/if}

<style>
  .related { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-1) var(--sp-3); padding: var(--sp-2) var(--sp-4); border-bottom: 1px solid var(--border); font-size: var(--fs-xs); color: var(--fg-dim); }
  .lbl { color: var(--fg-faint); }
  .row { display: inline-flex; align-items: center; gap: var(--sp-2); min-width: 0; }
  .row.cur .br { color: var(--fg); font-weight: 600; }
  .br { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 28ch; }
  .pr { color: var(--accent); text-decoration: none; }
  .pr.st-merged { color: var(--merged, var(--accent)); }
  .pr.st-closed { color: var(--fg-faint); }
  .none { color: var(--fg-faint); }
</style>
