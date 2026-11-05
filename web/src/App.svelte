<script lang="ts">
  import { onMount } from 'svelte';
  import { mock, openPalette, saveToken, startNewTask, startSync, ui, toast } from './lib/app.svelte';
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

<div class="app" class:show-pane={ui.mobilePane}>
  <header class="topbar">
    <span class="logo">orch</span>
    {#if mock}<span class="chip warn" title="In-memory fake backend">mock</span>{/if}
    <span class="conn" class:ok={ui.conn === 'open'} title={`events: ${ui.conn}`}></span>
    <span class="spacer"></span>
    <ForgeChip />
    <button class="ghost" onclick={() => openPalette('all')} title="Command palette">
      <span class="hide-sm">Search</span> <kbd>⌘K</kbd>
    </button>
    <button onclick={() => startNewTask()} title="New task (n)">+ <span class="hide-sm">New</span></button>
    <button class="ghost" onclick={() => (ui.help = true)} title="Keybindings (?)">?</button>
  </header>

  <aside class="list"><ListPanel /></aside>
  <main class="pane"><TaskPane /></main>

  <footer class="status">
    {#if ui.pendingKeys}<kbd>{ui.pendingKeys}</kbd> <span class="dim">waiting for next key…</span>
    {:else}<span class="dim"><kbd>⌘K</kbd> palette · <kbd>n</kbd> new · <kbd>j</kbd><kbd>k</kbd> move · <kbd>s</kbd> snooze · <kbd>?</kbd> help</span>{/if}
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
  {#each ui.toasts as t (t.id)}<div class="toast" class:error={t.kind === 'error'}>{t.text}</div>{/each}
</div>

<style>
  .app {
    height: 100%;
    display: grid;
    grid-template-columns: minmax(280px, 340px) 1fr;
    grid-template-rows: 38px 1fr 24px;
    grid-template-areas: 'top top' 'list pane' 'status status';
  }
  .topbar {
    grid-area: top;
    display: flex; align-items: center; gap: 8px;
    padding: 0 10px;
    border-bottom: 1px solid var(--border);
    background: var(--bg-elev);
  }
  .logo { font-weight: 700; letter-spacing: 0.02em; }
  .conn { width: 8px; height: 8px; border-radius: 50%; background: var(--err); }
  .conn.ok { background: var(--ok); }
  .spacer { flex: 1; }
  .list { grid-area: list; border-right: 1px solid var(--border); overflow: hidden; min-height: 0; background: var(--bg); }
  .pane { grid-area: pane; overflow: hidden; min-width: 0; min-height: 0; }
  .status {
    grid-area: status;
    border-top: 1px solid var(--border);
    background: var(--bg-elev);
    padding: 0 10px;
    display: flex; align-items: center; gap: 6px;
    font-size: 11.5px; white-space: nowrap; overflow: hidden;
  }
  .dim { color: var(--fg-faint); }
  .chip { font-size: 10.5px; padding: 0 6px; border-radius: 9px; border: 1px solid var(--border-strong); color: var(--fg-dim); }
  .chip.warn { color: var(--warn); border-color: var(--warn); }

  @media (max-width: 800px) {
    .app { grid-template-columns: 1fr; grid-template-areas: 'top' 'list' 'status'; grid-template-rows: 38px 1fr 0; }
    .pane { display: none; }
    .show-pane .list { display: none; }
    .show-pane { grid-template-areas: 'top' 'pane' 'status'; }
    .show-pane .pane { display: block; grid-area: pane; }
    .status { display: none; }
    .hide-sm { display: none; }
  }
</style>
