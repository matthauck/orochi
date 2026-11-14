<script lang="ts">
  import { onMount } from 'svelte';
  import { prFor, snooze, store, ui } from '../lib/app.svelte';
  import { isSnoozed, snoozePresets } from '../lib/snooze';

  const target = ui.snooze.target;
  const presets = snoozePresets(new Date());
  const active = $derived.by(() => {
    if (!target) return false;
    const src = target.kind === 'pr' ? prFor(target.ref) : store.tasks[target.id];
    return !!src && isSnoozed(src);
  });
  const label = $derived(
    !target ? '' : target.kind === 'pr' ? (prFor(target.ref)?.title ?? 'PR') : (store.tasks[target.id]?.title ?? 'task'),
  );
  const options = $derived([
    ...presets.map((p) => ({ label: p.label, hint: p.hint, body: p.body as import('../lib/types').SnoozeBody | null })),
    ...(active ? [{ label: 'Wake now (clear snooze)', hint: '', body: null }] : []),
  ]);
  let sel = $state(0);
  let box: HTMLElement | undefined = $state();

  function close() { ui.snooze.open = false; }
  function choose(i: number) {
    const o = options[i];
    if (!o || !target) return;
    close();
    void snooze(target, o.body);
  }
  function onkeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') { e.preventDefault(); close(); }
    else if (e.key === 'ArrowDown' || e.key === 'j') { e.preventDefault(); sel = Math.min(options.length - 1, sel + 1); }
    else if (e.key === 'ArrowUp' || e.key === 'k') { e.preventDefault(); sel = Math.max(0, sel - 1); }
    else if (e.key === 'PageDown' || e.key === 'End') { e.preventDefault(); sel = Math.min(options.length - 1, e.key === 'End' ? options.length : sel + 8); }
    else if (e.key === 'PageUp' || e.key === 'Home') { e.preventDefault(); sel = e.key === 'Home' ? 0 : Math.max(0, sel - 8); }
    else if (e.key === 'Enter') { e.preventDefault(); choose(sel); }
    else if (/^[1-9]$/.test(e.key) && Number(e.key) <= options.length) { e.preventDefault(); choose(Number(e.key) - 1); }
  }
  onMount(() => box?.focus());
</script>

<div class="overlay" role="presentation" onmousedown={(e) => { if (e.target === e.currentTarget) close(); }}>
  <div class="modal narrow" role="dialog" aria-label="Snooze" tabindex="-1" bind:this={box} {onkeydown}>
    <div class="hd"><h3>Snooze</h3><button class="ghost close-x" onclick={close} aria-label="Close">✕</button></div>
    <p class="dim t">{label}</p>
    {#each options as o, i}
      <button class="opt" class:sel={i === sel} onmousemove={() => (sel = i)} onclick={() => choose(i)}>
        <kbd>{i + 1}</kbd><span class="l">{o.label}</span><span class="dim">{o.hint}</span>
      </button>
    {/each}
  </div>
</div>

<style>
  .modal { outline: none; }
  .t { margin: 0 0 8px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .dim { color: var(--fg-faint); font-size: var(--fs-sm); }
  .opt { display: flex; width: 100%; gap: 10px; align-items: center; text-align: left; border-color: transparent; background: transparent; padding: 6px 8px; }
  .opt.sel { background: var(--bg-sel); }
  .l { flex: 1; }
  @media (max-width: 800px) { .opt { min-height: 52px; padding: var(--sp-2) var(--sp-3); } .t { white-space: normal; } }
</style>
