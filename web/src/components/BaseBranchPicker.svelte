<script lang="ts">
  // The branch a task's diff is against: its own pick, else its PR's base, else the repo's
  // default branch. Picking one stacks the diff on it (work started from another branch before
  // any PR exists); "automatic" goes back. The agent can pick it too (`set_base_branch`).
  import { api, errMsg, toast } from '../lib/app.svelte';
  import type { TaskView } from '../lib/types';

  let { task, current, source }: { task: TaskView; current: string; source: 'task' | 'pr' | 'default' | undefined } = $props();

  let branches = $state<string[] | null>(null);
  let busy = $state(false);
  const value = $derived(task.base_branch ?? '');

  async function loadBranches() {
    if (branches) return;
    try {
      branches = (await api.listBaseBranches(task.repo_id)).branches;
    } catch (e) {
      branches = [];
      toast(`Could not list branches: ${errMsg(e)}`, 'error');
    }
  }
  async function pick(v: string) {
    if (busy || v === value) return;
    busy = true;
    try {
      await api.updateTaskSettings(task.id, { base_branch: v || null });
    } catch (e) {
      toast(`Could not change the base branch: ${errMsg(e)}`, 'error');
    } finally {
      busy = false;
    }
  }
  const options = $derived.by(() => {
    const list = branches ?? (task.base_branch ? [task.base_branch] : []);
    return list.includes(value) || !value ? list : [value, ...list];
  });
  const autoLabel = $derived(source && source !== 'task' ? `automatic (${current})` : 'automatic (PR base or default)');
</script>

<label class="base" title={source === 'task' ? 'Picked for this task' : source === 'pr' ? "The PR's base branch" : "The repo's default branch"}>
  <span class="dim">vs</span>
  <select
    value={value}
    disabled={busy}
    onfocus={() => void loadBranches()}
    onmousedown={() => void loadBranches()}
    onchange={(e) => void pick((e.target as HTMLSelectElement).value)}
    aria-label="Base branch of the diff"
  >
    <option value="">{autoLabel}</option>
    {#each options as b (b)}
      <option value={b}>{b}</option>
    {/each}
  </select>
</label>

<style>
  .base { display: inline-flex; align-items: center; gap: 4px; font-size: var(--fs-sm); }
  .dim { color: var(--fg-faint); font-size: var(--fs-xs); }
  select { max-width: 16em; font: inherit; font-family: var(--mono, ui-monospace, monospace); font-size: var(--fs-xs); }
</style>
