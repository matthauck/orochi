<script lang="ts">
  import { sendMessage, setAutoResume, store } from '../lib/app.svelte';
  import { limitResumeBarText, limitResumeMs, limitsFor, usingCredits } from '../lib/limits';
  import { vendorLock, vendorOf } from '../lib/capabilities';
  import type { TaskView } from '../lib/types';

  // A usage limit stopped the turn and orochi will tell the agent to continue: say when, with a
  // way to do it now or to turn auto-resume off for the task.
  let { task }: { task: TaskView } = $props();
  let nowMs = $state(Date.now());
  $effect(() => {
    if (!task.limit_resume_at) return;
    nowMs = Date.now();
    const t = setInterval(() => (nowMs = Date.now()), 30_000);
    return () => clearInterval(t);
  });
  const limits = $derived(limitsFor(store.usage, vendorLock(task) ?? vendorOf(task.model)));
  const at = $derived(task.done_at ? null : limitResumeMs(task.limit_resume_at, limits, nowMs));
  // The plan's limit is reached and extra-usage credits are on: going on now bills them (`pause_on_overage`).
  const credits = $derived(usingCredits(limits, nowMs));
  const clock = (ms: number) => new Date(ms).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
  let busy = $state(false);
  async function act(f: () => Promise<unknown>) {
    busy = true;
    try { await f(); } finally { busy = false; }
  }
</script>

{#if at !== null}
  <div class="limitbar" role="status">
    <span class="txt" title={credits
      ? 'The plan’s usage limit is reached and going on would bill extra-usage credits, so orochi stopped the turn. It continues once the window resets (checked at least every 30 minutes); a message you send now goes ahead on credits.'
      : 'orochi tells the agent to continue once the usage window resets (checked at least every 30 minutes). Sending a message replaces this.'}>{limitResumeBarText(at, nowMs, clock, credits)}</span>
    <button type="button" class="ghost act" disabled={busy} onclick={() => act(() => sendMessage(task.id, 'Continue where you left off.'))}
      title={credits ? 'Send “continue” now and let this turn spend extra-usage credits' : 'Send “continue” now (if the limit is still in effect, the turn stops again and is rescheduled)'}
      >{credits ? 'Continue on credits' : 'Resume now'}</button>
    <button type="button" class="ghost x" disabled={busy} onclick={() => act(() => setAutoResume(task.id, false))}
      title="Turn auto-resume off for this task (turn it back on with the auto-resume chip in the header)" aria-label="Turn auto-resume off for this task">
      <svg viewBox="0 0 16 16" aria-hidden="true"><path d="m4 4 8 8M12 4l-8 8" /></svg>
    </button>
  </div>
{/if}

<style>
  .limitbar {
    display: flex; align-items: center; gap: 8px; margin: 0 12px 6px; padding: 4px 6px 4px 10px;
    border-radius: var(--r-lg); background: var(--warn-soft); color: var(--warn);
    font-size: var(--fs-sm); font-variant-numeric: tabular-nums;
  }
  .txt { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 600; }
  .act { color: inherit; font-size: var(--fs-xs); font-weight: 600; padding: 2px 8px; }
  .x { color: inherit; padding: 2px; width: 22px; height: 22px; display: inline-grid; place-items: center; }
  .x svg { width: 12px; height: 12px; stroke: currentColor; stroke-width: 1.8; fill: none; stroke-linecap: round; }
</style>
