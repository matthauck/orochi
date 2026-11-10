<script lang="ts">
  import { onMount } from 'svelte';
  import { dismissToast, mock, store, openPalette, saveToken, setListHidden, setListW, startNewTask, startSync, ui, toast } from './lib/app.svelte';
  import { activeScopes, bindings, REGISTRY } from './lib/commands';
  import { nextKeys, normalizeKey, SequenceMatcher, type NextKey } from './lib/keymap';
  import { DoubleKey } from './lib/interrupt';
  import ListPanel from './components/ListPanel.svelte';
  import TaskPane from './components/TaskPane.svelte';
  import Palette from './components/Palette.svelte';
  import HelpOverlay from './components/HelpOverlay.svelte';
  import NewTask from './components/NewTask.svelte';
  import SettingsPicker from './components/SettingsPicker.svelte';
  import ConfirmDone from './components/ConfirmDone.svelte';
  import ConfirmDelete from './components/ConfirmDelete.svelte';
  import ConfirmReviewRemoval from './components/ConfirmReviewRemoval.svelte';
  import SnoozePicker from './components/SnoozePicker.svelte';
  import ForgeChip from './components/ForgeChip.svelte';
  import CloneChip from './components/CloneChip.svelte';
  import DesktopNotifyButton from './components/DesktopNotifyButton.svelte';
  import WhichKey from './components/WhichKey.svelte';
  import { formatCost, totalCost } from './lib/usage';

  const matcher = new SequenceMatcher(bindings);
  let timer: ReturnType<typeof setTimeout> | undefined;
  // esc esc (outside text fields) interrupts. Not a keymap sequence: that would delay a single Esc.
  const doubleEsc = new DoubleKey(500);
  let tokenInput = $state('');
  // Which-key popup: the typed prefix and what each next key does. null = no sequence pending.
  let which = $state<{ keys: string; items: NextKey[] } | null>(null);
  function cancelPending() {
    clearTimeout(timer);
    matcher.reset();
    which = null;
  }
  const spendTasks = $derived(Object.values(store.tasks));
  const spendTotal = $derived(totalCost(spendTasks));

  const modalOpen = () => ui.palette.open || ui.help || ui.newTask.open || !!ui.confirm || !!ui.confirmReviewRemoval || ui.snooze.open;

  function isTyping(t: EventTarget | null): boolean {
    const el = t as HTMLElement | null;
    if (!el?.tagName) return false;
    return el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.tagName === 'SELECT' || el.isContentEditable;
  }

  function fire(id: string, e?: KeyboardEvent): boolean {
    const c = REGISTRY.get(id);
    if (!c) return false;
    if (c.when && !c.when()) return false;
    e?.preventDefault();
    void c.run();
    return true;
  }

  function onKeydown(e: KeyboardEvent) {
    const key = normalizeKey(e);
    if (!key) return;
    // ctrl-k / cmd-k works everywhere, including inside text fields and modals.
    if (key === 'ctrl-k') {
      e.preventDefault();
      cancelPending();
      if (ui.palette.open) ui.palette.open = false;
      else openPalette('all');
      return;
    }
    // Cmd-R is the browser's reload on macOS: leave it alone.
    if (key === 'ctrl-r' && e.metaKey) return;
    // ctrl-r renames the task, also from the composer (on macOS ctrl-r does not reload).
    if (key === 'ctrl-r') {
      e.preventDefault();
      if (modalOpen() || e.repeat || (e.target as HTMLElement | null)?.classList?.contains('rename')) return;
      fire('task.rename');
      return;
    }
    if (modalOpen()) {
      if (key === 'esc' || (key === '?' && ui.help && !isTyping(e.target))) {
        // modals handle their own esc; help closes here
        if (ui.help) { ui.help = false; e.preventDefault(); }
      }
      return;
    }
    if (isTyping(e.target)) return;
    const tag = (e.target as HTMLElement | null)?.tagName;
    if ((tag === 'BUTTON' || tag === 'A' || tag === 'SUMMARY') && (key === 'enter' || key === 'space')) return;
    if (e.isComposing) return;

    // Cmd-C is copy on macOS (ctrl-c is the interrupt); never treat it as an interrupt.
    if (key === 'ctrl-c' && e.metaKey) return;
    // A single Esc acts at once (pane.back etc.). A second one within 500ms interrupts the open task if the
    // first did not navigate away from it (the pane closed => no task => nothing to interrupt) and it is running.
    // Esc cancels a pending multi-key sequence and does nothing else.
    if (key === 'esc' && matcher.pending.length > 0) {
      cancelPending();
      doubleEsc.reset();
      e.preventDefault();
      return;
    }
    if (key === 'esc') {
      if (doubleEsc.hit(performance.now()) && fire('task.interrupt.esc', e)) return;
    } else doubleEsc.reset();

    clearTimeout(timer);
    const r = matcher.feed(key, activeScopes());
    if (r.kind === 'match') {
      which = null;
      fire(r.command, e);
    } else if (r.kind === 'pending') {
      e.preventDefault();
      which = {
        keys: r.keys.join(' '),
        items: nextKeys(r.keys, r.candidates, (id) => REGISTRY.get(id)?.title, (id) => REGISTRY.get(id)?.when?.() ?? true),
      };
      // Only a prefix that is itself a binding times out (and then fires it); any other waits for the next key (esc cancels).
      if (r.exact) {
        timer = setTimeout(() => {
          const cmd = matcher.flush();
          which = null;
          if (cmd) fire(cmd);
        }, 900);
      }
    } else {
      which = null;
    }
  }

  // ---- resizable list column ----
  const MIN_W = 260;
  let listEl: HTMLElement | undefined = $state();
  let dragging = $state(false);
  const maxW = () => Math.max(MIN_W, Math.floor(window.innerWidth * 0.6));
  const clampW = (w: number) => Math.round(Math.max(MIN_W, Math.min(maxW(), w)));
  const curW = () => listEl?.getBoundingClientRect().width ?? MIN_W;
  function dragStart(e: PointerEvent) {
    if (e.button !== 0) return;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    dragging = true;
    e.preventDefault();
  }
  function dragMove(e: PointerEvent) {
    if (!dragging || !listEl) return;
    setListW(clampW(e.clientX - listEl.getBoundingClientRect().left));
  }
  function dragEnd() { dragging = false; }
  function resizeKey(e: KeyboardEvent) {
    const step = e.shiftKey ? 64 : 16;
    if (e.key === 'ArrowLeft') setListW(clampW(curW() - step));
    else if (e.key === 'ArrowRight') setListW(clampW(curW() + step));
    else if (e.key === 'Home') setListW(MIN_W);
    else if (e.key === 'End') setListW(maxW());
    else if (e.key === 'Enter') setListW(null);
    else return;
    e.preventDefault();
    e.stopPropagation();
  }

  onMount(() => {
    const stop = startSync();
    return stop;
  });
</script>

<svelte:window onkeydown={onKeydown} onpointerdown={() => which && cancelPending()} />

<div class="app" class:show-pane={ui.mobilePane} class:list-hidden={ui.listHidden} class:dragging data-focus={ui.focus}
  style:--list-w={ui.listW ? `min(${ui.listW}px, 60vw)` : undefined}>
  <header class="topbar">
    <button class="ghost sidebar-toggle" class:on={!ui.listHidden} onclick={() => setListHidden(!ui.listHidden)}
      title={ui.listHidden ? 'Show the list (⌘B)' : 'Hide the list (⌘B)'} aria-label={ui.listHidden ? 'Show the list' : 'Hide the list'} aria-pressed={!ui.listHidden}>
      <svg viewBox="0 0 16 16" aria-hidden="true"><rect x="1.75" y="2.75" width="12.5" height="10.5" rx="2" /><path d="M6 3v10" />{#if !ui.listHidden}<path class="fill" d="M2.5 3.5h3v9h-3z" />{/if}</svg>
    </button>
    <span class="logo">orch</span>
    {#if mock}<span class="chip warn" title="In-memory fake backend">mock</span>{/if}
    <span class="conn" class:ok={ui.conn === 'open'} title={`events: ${ui.conn}`} role="img" aria-label={`Event stream ${ui.conn}`}></span>
    <span class="spacer"></span>
    <CloneChip />
    <ForgeChip />
    <DesktopNotifyButton />
    <button class="ghost" onclick={() => openPalette('all')} title="Command palette">
      <span class="hide-sm">Search</span> <kbd>⌘K</kbd>
    </button>
    <button class="primary" onclick={() => startNewTask()} title="New task (n)">+ <span class="hide-sm">New task</span></button>
    <button class="ghost" onclick={() => (ui.help = true)} title="Keybindings (?)" aria-label="Keybindings">?</button>
  </header>

  <aside class="list" aria-label="Work list" bind:this={listEl}>
    <ListPanel />
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions, a11y_no_noninteractive_tabindex -->
    <div class="resizer" role="separator" aria-orientation="vertical" aria-label="Resize list (arrow keys; shift for larger steps; double-click resets)"
      aria-valuemin={MIN_W} aria-valuenow={Math.round(ui.listW ?? listEl?.offsetWidth ?? MIN_W)} tabindex="0"
      onpointerdown={dragStart} onpointermove={dragMove} onpointerup={dragEnd} onpointercancel={dragEnd}
      ondblclick={() => setListW(null)} onkeydown={resizeKey}></div>
  </aside>
  <main class="pane"><TaskPane /></main>

  <footer class="status">
    <span class="dim"><kbd>j</kbd><kbd>k</kbd> move <kbd>⏎</kbd> open <kbd>esc</kbd> back <kbd>n</kbd> new <kbd>s</kbd> snooze <kbd>^R</kbd> rename <kbd>⌘K</kbd> palette <kbd>?</kbd> help</span>
    <span class="spacer"></span>
    {#if spendTotal > 0}<span class="spend" title="Total cost of the {spendTasks.length} tasks loaded in the list">spent {formatCost(spendTotal)}</span>{/if}
    <ForgeChip full />
  </footer>
</div>

{#if which && which.items.length > 0}<WhichKey keys={which.keys} items={which.items} />{/if}
{#if ui.palette.open}<Palette />{/if}
{#if ui.help}<HelpOverlay />{/if}
{#if ui.newTask.open}<NewTask />{/if}
{#if ui.picker.open}<SettingsPicker />{/if}
{#if ui.confirm}<ConfirmDone />{/if}
{#if ui.confirmDelete}<ConfirmDelete />{/if}
{#if ui.confirmReviewRemoval}<ConfirmReviewRemoval />{/if}
{#if ui.snooze.open}<SnoozePicker />{/if}

{#if ui.unauthorized && !mock}
  <div class="overlay"><div class="modal narrow">
    <h3>Access token required</h3>
    <p class="dim">The daemon rejected the request (401). Paste the token from <code>orch token</code>, or open the URL with <code>?token=…</code>.</p>
    <form onsubmit={(e) => { e.preventDefault(); if (tokenInput.trim()) saveToken(tokenInput); else toast('Enter a token', 'error'); }}>
      <input type="text" bind:value={tokenInput} placeholder="token" style="width:100%" />
      <div class="row end"><button class="primary" type="submit">Save</button></div>
    </form>
  </div></div>
{/if}

<div class="toasts">
  {#each ui.toasts as t (t.id)}
    <div class="toast" class:error={t.kind === 'error'} role={t.kind === 'error' ? 'alert' : 'status'}>
      <span>{t.text}</span>
      {#if t.action}{@const a = t.action}<button class="act" onclick={() => { dismissToast(t.id); a.run(); }}>{a.label}</button>{/if}
      <button aria-label="Dismiss" onclick={() => dismissToast(t.id)}>×</button>
    </div>
  {/each}
</div>

<style>
  .app {
    height: 100%;
    display: grid;
    grid-template-columns: var(--list-w) minmax(0, 1fr);
    grid-template-rows: var(--bar-h) minmax(0, 1fr) var(--status-h);
    grid-template-areas: 'top top' 'list pane' 'status status';
  }
  .topbar {
    grid-area: top;
    display: flex; align-items: center; gap: var(--sp-2);
    padding: 0 var(--sp-3);
    border-bottom: 1px solid var(--border);
    background: var(--bg-elev);
  }
  .app.list-hidden { grid-template-columns: minmax(0, 1fr); grid-template-areas: 'top' 'pane' 'status'; }
  .app.list-hidden .list { display: none; }
  .sidebar-toggle { padding: 4px 6px; margin-left: -4px; color: var(--fg-dim); display: inline-grid; place-items: center; }
  .sidebar-toggle svg { width: 16px; height: 16px; fill: none; stroke: currentColor; stroke-width: 1.4; }
  .sidebar-toggle svg .fill { fill: currentColor; stroke: none; opacity: 0.35; }
  .sidebar-toggle:hover { color: var(--fg); }
  .logo { font-weight: 750; font-size: var(--fs-md); letter-spacing: 0.01em; margin-right: var(--sp-1); }
  .conn { width: 8px; height: 8px; border-radius: 50%; background: var(--err); }
  .conn.ok { background: var(--ok); }
  .spacer { flex: 1; }
  .list { grid-area: list; border-right: 1px solid var(--border); overflow: hidden; min-height: 0; background: var(--bg); position: relative; box-shadow: inset 0 2px 0 transparent; }
  [data-focus='list'] .list { box-shadow: inset 0 2px 0 var(--accent); }
  .resizer {
    position: absolute; top: 0; bottom: 0; right: 0; width: 7px; cursor: col-resize; z-index: 6; touch-action: none;
    background: transparent; transition: background 0.12s;
  }
  .resizer:hover, .resizer:focus-visible, .dragging .resizer { background: color-mix(in srgb, var(--accent) 55%, transparent); }
  .resizer:focus-visible { outline: none; }
  .dragging { cursor: col-resize; user-select: none; }
  .pane { grid-area: pane; overflow: hidden; min-width: 0; min-height: 0; }
  .status {
    grid-area: status;
    border-top: 1px solid var(--border);
    background: var(--bg-elev);
    padding: 0 var(--sp-3);
    display: flex; align-items: center; gap: var(--sp-2);
    font-size: var(--fs-xs); white-space: nowrap; overflow: hidden;
  }
  .status kbd { margin-right: 2px; }
  .status .dim kbd:not(:first-child) { margin-left: var(--sp-2); }
  .dim { color: var(--fg-faint); }
  .spend { color: var(--fg-dim); font-variant-numeric: tabular-nums; cursor: default; }
  .chip { font-size: var(--fs-xs); font-weight: 600; padding: 0 8px; line-height: 18px; border-radius: var(--r-pill); border: 1px solid var(--border-strong); color: var(--fg-dim); }
  .chip.warn { color: var(--warn); border-color: color-mix(in srgb, var(--warn) 55%, transparent); background: var(--warn-soft); }

  @media (max-width: 800px) {
    .app { grid-template-columns: minmax(0, 1fr); grid-template-areas: 'top' 'list' 'status'; grid-template-rows: var(--bar-h) minmax(0, 1fr) 0; }
    .pane { display: none; }
    .resizer { display: none; }
    .show-pane .list { display: none; }
    .show-pane { grid-template-areas: 'top' 'pane' 'status'; }
    .show-pane .pane { display: block; grid-area: pane; }
    /* Narrow screens already switch between list and pane: ignore the hidden setting. */
    .app.list-hidden:not(.show-pane) { grid-template-areas: 'top' 'list' 'status'; }
    .app.list-hidden:not(.show-pane) .list { display: block; }
    .sidebar-toggle { display: none; }
    .status { display: none; }
    .hide-sm { display: none; }
    .toasts { bottom: 12px; }
  }
</style>
