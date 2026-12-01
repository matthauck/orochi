<script lang="ts">
  // A background job's output (the file claude writes it to, followed by the daemon): the tail once,
  // then live `background_output` chunks. Follows the end while the reader is there.
  import { tick } from 'svelte';
  import { api, store } from '../lib/app.svelte';
  import { bgKey, mergeBgTail } from '../lib/bgoutput';

  let { taskId, id, running }: { taskId: string; id: string; running: boolean } = $props();

  const key = $derived(bgKey(taskId, id));
  const out = $derived(store.bgOutput[key]);
  let phase = $state<'loading' | 'ok' | 'none'>('loading');

  $effect(() => {
    const k = key;
    let live = true;
    phase = 'loading';
    api.backgroundOutput(taskId, id).then(
      (t) => {
        if (!live) return;
        store.bgOutput[k] = mergeBgTail(store.bgOutput[k], t);
        phase = 'ok';
      },
      // None recorded (older claude, tmux backend) or the file is gone: show live chunks if any came.
      () => { if (live) phase = store.bgOutput[k] ? 'ok' : 'none'; },
    );
    return () => { live = false; };
  });

  let pre: HTMLElement | undefined = $state();
  let atEnd = true;
  const onScroll = () => {
    if (pre) atEnd = pre.scrollHeight - pre.scrollTop - pre.clientHeight < 24;
  };
  $effect(() => {
    void out?.text;
    if (!atEnd) return;
    void tick().then(() => { if (pre) pre.scrollTop = pre.scrollHeight; });
  });
</script>

<div class="lbl">Output{#if running}{' '}<span class="live">· live</span>{/if}</div>
{#if out && out.text}
  <pre class="code out" bind:this={pre} onscroll={onScroll}>{#if out.start > 0}<span class="dim">… earlier output not loaded …{'\n'}</span>{/if}{out.text}</pre>
{:else if phase === 'loading' && !out}
  <div class="small dim">Loading…</div>
{:else if phase === 'none' && !out}
  <div class="small dim">{running ? 'No output yet (or claude did not say where it goes).' : 'No output recorded.'}</div>
{:else}
  <div class="small dim">{running ? 'No output yet…' : 'No output.'}</div>
{/if}

<style>
  .lbl { font-size: var(--fs-xs); font-weight: 600; color: var(--fg-faint); margin: var(--sp-2) 0 2px; }
  .live { color: var(--accent); font-weight: 500; }
  pre.out { margin: 0; background: var(--bg-sunk); border-radius: var(--r); padding: var(--sp-2) var(--sp-3); overflow: auto; white-space: pre-wrap; overflow-wrap: anywhere; max-height: 360px; font-size: var(--fs-xs); line-height: 1.5; }
  .dim { color: var(--fg-faint); }
  .small { font-size: var(--fs-sm); }
</style>
