<script lang="ts" module>
  export interface MenuItem {
    label: string;
    /** Display key hint ("s", "g o"); shown dim on the right. */
    hint?: string;
    title?: string;
    disabled?: boolean;
    danger?: boolean;
    run: () => void;
  }
</script>

<script lang="ts">
  import { tick } from 'svelte';

  let { items, label = 'More actions' }: { items: MenuItem[]; label?: string } = $props();
  let open = $state(false);
  let root: HTMLElement | undefined = $state();
  let trigger: HTMLButtonElement | undefined = $state();

  const enabled = () => [...(root?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)') ?? [])];

  async function show() {
    open = true;
    await tick();
    enabled()[0]?.focus();
  }
  function close(refocus = true) {
    open = false;
    if (refocus) trigger?.focus();
  }
  function step(dir: 1 | -1) {
    const els = enabled();
    if (!els.length) return;
    const i = els.indexOf(document.activeElement as HTMLButtonElement);
    els[i < 0 ? (dir === 1 ? 0 : els.length - 1) : (i + dir + els.length) % els.length].focus();
  }
  // The app's global key handler would read these as list/pane navigation: the menu owns them while it is open.
  function onKey(e: KeyboardEvent) {
    if (!open) {
      if (e.key === 'ArrowDown' && e.target === trigger) { e.preventDefault(); e.stopPropagation(); void show(); }
      return;
    }
    e.stopPropagation();
    if (e.key === 'Escape') { e.preventDefault(); close(); }
    else if (e.key === 'ArrowDown' || e.key === 'j') { e.preventDefault(); step(1); }
    else if (e.key === 'ArrowUp' || e.key === 'k') { e.preventDefault(); step(-1); }
    else if (e.key === 'PageDown') { e.preventDefault(); enabled().at(-1)?.focus(); }
    else if (e.key === 'PageUp') { e.preventDefault(); enabled()[0]?.focus(); }
    else if (e.key === 'Home') { e.preventDefault(); enabled()[0]?.focus(); }
    else if (e.key === 'End') { e.preventDefault(); enabled().at(-1)?.focus(); }
    else if (e.key === 'Tab') close(false);
  }
  function pick(it: MenuItem) {
    close();
    it.run();
  }
  function onWindowPointer(e: PointerEvent) {
    if (open && root && !root.contains(e.target as Node)) close(false);
  }
</script>

<svelte:window onpointerdown={onWindowPointer} />

<span class="menu" bind:this={root} onkeydown={onKey} role="presentation">
  <button class="ghost trig" bind:this={trigger} aria-haspopup="menu" aria-expanded={open} aria-label={label} title={label}
    onclick={() => (open ? close(false) : void show())}>⋯</button>
  {#if open}
    <div class="pop" role="menu" aria-label={label}>
      {#each items as it (it.label)}
        <button class="item" class:danger={it.danger} role="menuitem" disabled={it.disabled} title={it.title} onclick={() => pick(it)}>
          <span>{it.label}</span>{#if it.hint}<kbd>{it.hint}</kbd>{/if}
        </button>
      {/each}
    </div>
  {/if}
</span>

<style>
  .menu { position: relative; display: inline-flex; }
  .trig { font-size: var(--fs-md); line-height: 1; padding: 2px 8px; letter-spacing: 1px; }
  .pop {
    position: absolute; right: 0; top: calc(100% + 4px); z-index: 30; min-width: 220px; padding: 4px;
    display: flex; flex-direction: column; background: var(--bg-elev); border: 1px solid var(--border);
    border-radius: var(--r-lg); box-shadow: var(--shadow);
  }
  .item { display: flex; justify-content: space-between; align-items: center; gap: var(--sp-4); width: 100%; text-align: left; border: 0; background: transparent; padding: 5px 10px; border-radius: 4px; font-size: var(--fs-sm); color: var(--fg); }
  .item:hover:not(:disabled), .item:focus-visible { background: var(--ctl-hover); outline: none; }
  .item:disabled { color: var(--fg-faint); }
  .item.danger { color: var(--err); }
  .item kbd { opacity: 0.7; }
  @media (max-width: 800px) {
    .trig { min-width: 44px; font-size: 20px; }
    .pop { position: fixed; left: 8px; right: 8px; top: auto; bottom: calc(8px + env(safe-area-inset-bottom)); min-width: 0; padding: var(--sp-2); z-index: 60; max-height: 70dvh; overflow-y: auto; box-shadow: 0 0 0 100vmax var(--scrim), var(--shadow); }
    .item { font-size: var(--fs-base); padding: 0 var(--sp-3); min-height: 48px; }
  }
</style>
