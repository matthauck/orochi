<script lang="ts">
  // A `[r:<id>]` report item reference in a message: opens the item in the task's Report tab.
  import { openReportItem, reportFor } from '../lib/app.svelte';

  let { taskId, id }: { taskId: string; id: string } = $props();
  const it = $derived(reportFor(taskId).find((x) => x.id === id));
  const label = $derived(it ? (it.title.length > 48 ? `${it.title.slice(0, 47)}…` : it.title) : 'report item');
</script>

<button class="chip" data-report-ref={id} onclick={() => openReportItem(taskId, id)} title={it?.title ?? `Report item ${id}`} aria-label="Open report item {it?.title ?? id}">
  <span aria-hidden="true">◇</span> {label}
</button>

<style>
  .chip { display: inline; padding: 0 6px; margin: 0 1px; border: 0; border-radius: 9px; background: var(--ctl); color: var(--accent); font: var(--fs-xs)/1.5 var(--sans); cursor: pointer; white-space: nowrap; }
  .chip:hover { text-decoration: underline; }
</style>
