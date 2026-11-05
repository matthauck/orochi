<script lang="ts">
  import { onMount } from 'svelte';
  import { cancelApprove, confirmApprove, draftFor, ui } from '../lib/app.svelte';

  let btn: HTMLButtonElement | undefined = $state();
  onMount(() => btn?.focus());

  const c = $derived(ui.draftConfirm);
  const d = $derived(c ? draftFor(c.id) : null);
  const stale = $derived(!!c && !!d && (d.rev !== c.rev || d.status !== 'pending'));
  const short = (s: string) => s.slice(0, 8);

  function onKey(e: KeyboardEvent) {
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    if (e.key === 'y' || e.key === 'Y') {
      e.preventDefault();
      e.stopPropagation();
      if (!stale) void confirmApprove();
    } else if (e.key === 'Escape' || e.key === 'n' || e.key === 'N') {
      e.preventDefault();
      e.stopPropagation();
      cancelApprove();
    }
  }
</script>

<svelte:window onkeydowncapture={onKey} />

{#if c && d}
  <div class="overlay" role="presentation" onmousedown={(e) => { if (e.target === e.currentTarget) cancelApprove(); }}>
    <div class="modal wide" role="alertdialog" aria-modal="true" aria-labelledby="dc-title">
      <h3 id="dc-title">
        {#if d.kind === 'review'}Post this review to {d.pr?.owner}/{d.pr?.repo}#{d.pr?.number}?
        {:else if d.kind === 'reply'}Post this reply on {d.pr?.owner}/{d.pr?.repo}#{d.pr?.number}?
        {:else if d.kind === 'push'}Push {d.payload.branch} to {d.payload.remote}?
        {:else if d.kind === 'reset_slot'}Reset slot {d.payload.slot_name} and lease it to the queued task?
        {:else}Open this pull request in {d.payload.owner}/{d.payload.repo}?{/if}
      </h3>
      <div class="what" data-confirm-body>
        <p class="lead">This is exactly what will be sent:</p>
        {#if d.kind === 'review'}
          <div><strong>{d.payload.event.replace('_', ' ')}</strong>{#if d.payload.commit_id}{' '}on <span class="mono">{short(d.payload.commit_id)}</span>{/if}</div>
          {#if d.payload.body}<pre>{d.payload.body}</pre>{/if}
          {#each d.payload.comments as cm}
            <div class="cm"><span class="mono">{cm.path}:{cm.line}</span><pre>{cm.body}</pre></div>
          {/each}
        {:else if d.kind === 'reply'}
          <pre>{d.payload.body}</pre>
          <div class="dim">{d.payload.in_reply_to ? `in reply to comment ${d.payload.in_reply_to}` : 'as a conversation comment'}</div>
        {:else if d.kind === 'push'}
          <pre class="mono">git push {d.payload.remote} {short(d.payload.head_sha)}:refs/heads/{d.payload.branch}</pre>
          <ul>{#each d.payload.commits as cm}<li><span class="mono">{short(cm.sha)}</span> {cm.subject}</li>{/each}</ul>
          <div class="dim">{d.payload.files.length} files, +{d.payload.additions} −{d.payload.deletions}. No force; the default branch is never pushed.</div>
        {:else if d.kind === 'reset_slot'}
          <div><strong>Discard everything in slot {d.payload.slot_name}</strong> <span class="dim">({d.payload.summary})</span></div>
          <ul>
            {#each d.payload.unpushed as u (u)}<li class="mono">unpushed: {u}</li>{/each}
            {#each d.payload.uncommitted as f (f)}<li class="mono">{f}</li>{/each}
          </ul>
          <div class="dim">Then the slot is reset to the default branch and the oldest queued task starts in it.</div>
        {:else}
          <div><strong>{d.payload.title}</strong> <span class="dim">{d.payload.draft ? '(draft PR)' : ''}</span></div>
          <div class="dim mono">{d.payload.base} ← {d.payload.head}</div>
          {#if d.payload.body}<pre>{d.payload.body}</pre>{/if}
        {/if}
      </div>
      {#if stale}<p class="warn">This draft changed since you opened this dialog. Cancel and look again.</p>{/if}
      <div class="row end">
        <button class="ghost" onclick={cancelApprove}>Cancel <kbd>esc</kbd></button>
        <button class="primary" bind:this={btn} disabled={stale || c.busy} onclick={() => void confirmApprove()}>
          {c.busy ? 'Sending…' : d.kind === 'push' ? 'Push' : d.kind === 'open_pr' ? 'Open PR' : d.kind === 'reset_slot' ? 'Reset' : 'Post'} <kbd>y</kbd>
        </button>
      </div>
    </div>
  </div>
{/if}

<style>
  .modal.wide { width: min(640px, 100%); padding: 14px 16px; }
  .what { overflow-y: auto; max-height: 50vh; border: 1px solid var(--border); border-radius: 6px; padding: 8px 10px; background: var(--bg); }
  .lead { margin: 0 0 6px; color: var(--fg-dim); font-size: var(--fs-sm); }
  pre { white-space: pre-wrap; word-break: break-word; margin: 4px 0; font: inherit; }
  pre.mono { font-family: var(--mono, monospace); font-size: var(--fs-sm); }
  .cm { margin-top: 6px; border-left: 2px solid var(--border-strong); padding-left: 8px; }
  ul { margin: 6px 0; padding-left: 18px; font-size: var(--fs-sm); }
  .dim { color: var(--fg-faint); font-size: var(--fs-xs); }
  .warn { color: var(--warn); font-size: var(--fs-sm); }
</style>
