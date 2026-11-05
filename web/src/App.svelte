<script lang="ts">
  import { onMount } from 'svelte';
  import { dismissToast, mock, openPalette, saveToken, startNewTask, startSync, ui, toast } from './lib/app.svelte';
  import { activeScopes, bindings, REGISTRY } from './lib/commands';
  import { normalizeKey, SequenceMatcher } from './lib/keymap';
  import ListPanel from './components/ListPanel.svelte';
  import TaskPane from './components/TaskPane.svelte';
  import Palette from './components/Palette.svelte';
  import HelpOverlay from './components/HelpOverlay.svelte';
  import NewTask from './components/NewTask.svelte';
  import SettingsPicker from './components/SettingsPicker.svelte';
  import ConfirmDone from './components/ConfirmDone.svelte';
  import ConfirmDelete from './components/ConfirmDelete.svelte';
  import SnoozePicker from './components/SnoozePicker.svelte';
  import ForgeChip from './components/ForgeChip.svelte';
  import DraftConfirm from './components/DraftConfirm.svelte';

  const matcher = new SequenceMatcher(bindings);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let tokenInput = $state('');

  const modalOpen = () => ui.palette.open || ui.help || ui.newTask.open || !!ui.confirm || ui.snooze.open || !!ui.draftConfirm;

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
      if (ui.palette.open) ui.palette.open = false;
      else openPalette('all');
      return;
    }
    // ctrl-r / cmd-r renames the task, also from the composer; never reloads the page while the app has focus.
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

    clearTimeout(timer);
    const r = matcher.feed(key, activeScopes());
    if (r.kind === 'match') {
      ui.pendingKeys = '';
      fire(r.command, e);
    } else if (r.kind === 'pending') {
      e.preventDefault();
      ui.pendingKeys = r.keys.join(' ');
      timer = setTimeout(() => {
        const cmd = matcher.flush();
        ui.pendingKeys = '';
        if (cmd) fire(cmd);
      }, 900);
    } else {
      ui.pendingKeys = '';
    }
  }

  onMount(() => {
    const stop = startSync();
    return stop;
  });
</script>

<svelte:window onkeydown={onKeydown} />

<div class="app" class:show-pane={ui.mobilePane} data-focus={ui.focus}>
  <header class="topbar">
    <span class="logo">orch</span>
    {#if mock}<span class="chip warn" title="In-memory fake backend">mock</span>{/if}
    <span class="conn" class:ok={ui.conn === 'open'} title={`events: ${ui.conn}`} role="img" aria-label={`Event stream ${ui.conn}`}></span>
    <span class="spacer"></span>
    <ForgeChip />
    <button class="ghost" onclick={() => openPalette('all')} title="Command palette">
      <span class="hide-sm">Search</span> <kbd>⌘K</kbd>
    </button>
    <button class="primary" onclick={() => startNewTask()} title="New task (n)">+ <span class="hide-sm">New task</span></button>
    <button class="ghost" onclick={() => (ui.help = true)} title="Keybindings (?)" aria-label="Keybindings">?</button>
  </header>

  <aside class="list" aria-label="Work list"><ListPanel /></aside>
  <main class="pane"><TaskPane /></main>

  <footer class="status">
    {#if ui.pendingKeys}<kbd>{ui.pendingKeys}</kbd> <span class="dim">waiting for next key…</span>
    {:else}<span class="dim"><kbd>j</kbd><kbd>k</kbd> move <kbd>⏎</kbd> open <kbd>esc</kbd> back <kbd>n</kbd> new <kbd>s</kbd> snooze <kbd>^R</kbd> rename <kbd>⌘K</kbd> palette <kbd>?</kbd> help</span>{/if}
    <span class="spacer"></span>
    <ForgeChip full />
  </footer>
</div>

{#if ui.palette.open}<Palette />{/if}
{#if ui.help}<HelpOverlay />{/if}
{#if ui.newTask.open}<NewTask />{/if}
{#if ui.picker.open}<SettingsPicker />{/if}
{#if ui.confirm}<ConfirmDone />{/if}
{#if ui.confirmDelete}<ConfirmDelete />{/if}
{#if ui.snooze.open}<SnoozePicker />{/if}
{#if ui.draftConfirm}<DraftConfirm />{/if}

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
      <span>{t.text}</span><button aria-label="Dismiss" onclick={() => dismissToast(t.id)}>×</button>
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
  .logo { font-weight: 750; font-size: var(--fs-md); letter-spacing: 0.01em; margin-right: var(--sp-1); }
  .conn { width: 8px; height: 8px; border-radius: 50%; background: var(--err); }
  .conn.ok { background: var(--ok); }
  .spacer { flex: 1; }
  .list { grid-area: list; border-right: 1px solid var(--border); overflow: hidden; min-height: 0; background: var(--bg); box-shadow: inset 0 2px 0 transparent; }
  [data-focus='list'] .list { box-shadow: inset 0 2px 0 var(--accent); }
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
  .chip { font-size: var(--fs-xs); font-weight: 600; padding: 0 8px; line-height: 18px; border-radius: var(--r-pill); border: 1px solid var(--border-strong); color: var(--fg-dim); }
  .chip.warn { color: var(--warn); border-color: color-mix(in srgb, var(--warn) 55%, transparent); background: var(--warn-soft); }

  @media (max-width: 800px) {
    .app { grid-template-columns: minmax(0, 1fr); grid-template-areas: 'top' 'list' 'status'; grid-template-rows: var(--bar-h) minmax(0, 1fr) 0; }
    .pane { display: none; }
    .show-pane .list { display: none; }
    .show-pane { grid-template-areas: 'top' 'pane' 'status'; }
    .show-pane .pane { display: block; grid-area: pane; }
    .status { display: none; }
    .hide-sm { display: none; }
    .toasts { bottom: 12px; }
  }
</style>
