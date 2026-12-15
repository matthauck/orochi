<script lang="ts">
  import { onMount } from 'svelte';
  import CodexSignedOutHint from './CodexSignedOutHint.svelte';
  import { setTaskSetting, store, ui } from '../lib/app.svelte';
  import { backendDefault, choicesFor, effectiveOf, fieldName, defaultLabel, AUTO_NOTE, type Backend } from '../lib/taskSettings';
  import { LOCK_HINT, VENDOR_LABEL, capsOf, effortsFor, modeAllowed, modelChoicesFor, modelVendor, vendorLock } from '../lib/capabilities';

  const field = ui.picker.field;
  const task = store.tasks[ui.picker.taskId ?? ''];
  const kind = task?.kind ?? 'work';
  const current = $derived(task ? effectiveOf(task, ui.options)[field] : null);
  const own = $derived(task?.[field] ?? null);
  const lock = $derived(vendorLock(task));
  const caps = $derived(capsOf(task, ui.options));
  // The model the task runs and its backend, so "Default" names that backend's own default (Codex's on a Codex task).
  const runModel = $derived(task ? (effectiveOf(task, ui.options).model.value ?? task.model ?? null) : null);
  const backend = $derived<Backend>({ vendor: lock ?? modelVendor(ui.options, runModel), model: runModel });

  let query = $state(field === 'model' ? (task?.model ?? '') : '');
  let sel = $state(0);
  let box: HTMLElement | undefined = $state();
  let input: HTMLInputElement | undefined = $state();

  type Row = { value: string | null; label: string; hint: string; group?: string; risk: 'normal' | 'auto' | 'dangerous'; enabled: boolean };
  const rows = $derived.by((): Row[] => {
    if (field === 'permission_mode') {
      // Keep the current mode visible even when the backend does not support it, but never offer others.
      return choicesFor(field, ui.options, kind, backend).filter((r) => r.value === null || modeAllowed(caps, r.value) || r.value === current?.value);
    }
    if (field === 'effort') {
      const allowed = effortsFor(ui.options, caps, runModel);
      return choicesFor(field, { ...ui.options, efforts: [...new Set([...ui.options.efforts, ...allowed])] }, kind, backend).filter((r) => r.value === null || allowed.includes(r.value));
    }
    const def: Row = { value: null, label: defaultLabel('model', ui.options, kind, backend), hint: 'use the configured default', risk: 'normal', enabled: true };
    const rest = modelChoicesFor(ui.options, query, lock).map((c): Row => ({
      value: c.value, label: c.free ? `Use "${c.value}"` : c.label, hint: c.free ? 'full model name' : c.label !== c.value ? c.value : 'alias',
      group: VENDOR_LABEL[c.vendor], risk: 'normal', enabled: true,
    }));
    return query.trim() ? rest : [def, ...rest];
  });
  $effect(() => { rows; sel = Math.min(sel, Math.max(0, rows.length - 1)); });
  // Start on the row matching the current override.
  onMount(() => {
    const i = rows.findIndex((r) => r.value === own);
    if (i >= 0) sel = i;
    (field === 'model' ? input : box)?.focus();
  });

  function close() { ui.picker.open = false; }
  function choose(i: number) {
    const r = rows[i];
    if (!r || !r.enabled || !task) return;
    close();
    void setTaskSetting(task.id, field, r.value);
  }
  function onkeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') { e.preventDefault(); close(); }
    else if (e.key === 'ArrowDown' || (e.ctrlKey && e.key === 'n') || (field !== 'model' && e.key === 'j')) { e.preventDefault(); sel = Math.min(rows.length - 1, sel + 1); }
    else if (e.key === 'ArrowUp' || (e.ctrlKey && e.key === 'p') || (field !== 'model' && e.key === 'k')) { e.preventDefault(); sel = Math.max(0, sel - 1); }
    else if (e.key === 'PageDown' || e.key === 'End') { e.preventDefault(); sel = Math.min(rows.length - 1, e.key === 'End' ? rows.length : sel + 8); }
    else if (e.key === 'PageUp' || e.key === 'Home') { e.preventDefault(); sel = e.key === 'Home' ? 0 : Math.max(0, sel - 8); }
    else if (e.key === 'Enter') { e.preventDefault(); choose(sel); }
    else if (field !== 'model' && /^[1-9]$/.test(e.key) && Number(e.key) <= rows.length) { e.preventDefault(); choose(Number(e.key) - 1); }
  }
</script>

<div class="overlay" role="presentation" onmousedown={(e) => { if (e.target === e.currentTarget) close(); }}>
  <div class="modal narrow" role="dialog" aria-label="Set {fieldName(field)}" tabindex="-1" bind:this={box} {onkeydown}>
    <div class="hd"><h3>{fieldName(field)}</h3><button class="ghost close-x" onclick={close} aria-label="Close">✕</button></div>
    <p class="dim t">{task?.title} · now {current?.value ?? backendDefault(field, ui.options, backend)} ({current?.source ?? '?'})</p>
    {#if field === 'model'}
      <input bind:this={input} bind:value={query} placeholder="alias or full model name" spellcheck="false" autocomplete="off" />
    {/if}
    {#if field === 'model'}<CodexSignedOutHint model={query.trim() || rows[sel]?.value} />{/if}
    {#if field === 'model' && lock}<p class="dim hint">{VENDOR_LABEL[lock]} models only. {LOCK_HINT}</p>{/if}
    {#each rows as r, i}
      {#if r.group && r.group !== rows[i - 1]?.group}<div class="grp">{r.group}</div>{/if}
      <button class="opt" class:sel={i === sel} class:auto={r.risk === 'auto'} class:danger={r.risk === 'dangerous'} disabled={!r.enabled}
        onmousemove={() => (sel = i)} onclick={() => choose(i)}>
        {#if field !== 'model'}<kbd>{i + 1}</kbd>{/if}
        <span class="l">{r.label}{#if r.value === own && own != null} <span class="cur">current</span>{/if}</span>
        <span class="dim h">{r.hint}</span>
      </button>
    {/each}
    {#if field === 'permission_mode' && rows[sel]?.risk === 'auto'}
      <p class="note auto">{AUTO_NOTE()}</p>
    {/if}
    <p class="dim foot">Applies from the next turn: an idle session restarts with <code>--resume</code>.</p>
  </div>
</div>

<style>
  .modal { outline: none; }
  .t { margin: 0 0 8px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .dim { color: var(--fg-faint); font-size: var(--fs-sm); }
  input { width: 100%; margin-bottom: 6px; }
  .opt { display: flex; width: 100%; gap: 10px; align-items: baseline; text-align: left; border-color: transparent; background: transparent; padding: 6px 8px; }
  .opt.sel { background: var(--bg-sel); }
  .opt:disabled { opacity: 0.5; cursor: not-allowed; }
  .opt.auto .l { color: var(--accent); font-weight: 600; }
  .opt.danger .l { color: var(--err); font-weight: 700; }
  .l { white-space: nowrap; }
  .h { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .cur { font-size: var(--fs-xs); color: var(--ok); border: 1px solid var(--ok); border-radius: 8px; padding: 0 5px; margin-left: 4px; }
  .note { font-size: var(--fs-sm); margin: 8px 0 0; padding: 6px 8px; border-radius: 5px; }
  .note.auto { border: 1px solid var(--accent); color: var(--fg-dim); }
  .grp { font-size: var(--fs-xs); color: var(--fg-faint); text-transform: uppercase; letter-spacing: 0.06em; padding: 6px 8px 2px; }
  .hint { margin: 0 0 6px; }
  .foot { margin: 8px 0 0; }
  @media (max-width: 800px) {
    .t { white-space: normal; }
    .opt { flex-wrap: wrap; align-items: center; padding: var(--sp-2) var(--sp-3); min-height: 48px; }
    .l { white-space: normal; }
    .h { flex: 1 0 100%; white-space: normal; }
    input { min-height: 44px; }
  }
</style>
