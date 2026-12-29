<script lang="ts">
  import { onDestroy, onMount, untrack } from 'svelte';
  import { installCopyCode } from './lib/copycode';
  import { closeAgent, closeFind, closePane, diffNav, dismissToast, mock, store, openPalette, saveToken, setListHidden, setListW, startNewTask, startSync, ui, toast } from './lib/app.svelte';
  import { editProfiles, hostApp, hostProfile } from './lib/host';
  import { activeScopes, bindings, inDomFindView, REGISTRY, shortLabel } from './lib/commands';
  import { isTextFieldCtrlKey } from './lib/lineedit';
  import { nextKeys, normalizeKey, SequenceMatcher, type NextKey } from './lib/keymap';
  import { DoubleKey } from './lib/interrupt';
  import PaneFind from './components/PaneFind.svelte';
  import ListPanel from './components/ListPanel.svelte';
  import TaskPane from './components/TaskPane.svelte';
  import Palette from './components/Palette.svelte';
  import HelpOverlay from './components/HelpOverlay.svelte';
  import NewTask from './components/NewTask.svelte';
  import SettingsPicker from './components/SettingsPicker.svelte';
  import ConfirmDone from './components/ConfirmDone.svelte';
  import ConfirmArchiveGroup from './components/ConfirmArchiveGroup.svelte';
  import ConfirmBranch from './components/ConfirmBranch.svelte';
  import ConfirmDelete from './components/ConfirmDelete.svelte';
  import ConfirmPrune from './components/ConfirmPrune.svelte';
  import ImageViewer from './components/ImageViewer.svelte';
  import ConfirmReviewRemoval from './components/ConfirmReviewRemoval.svelte';
  import SnoozePicker from './components/SnoozePicker.svelte';
  import DrainChip from './components/DrainChip.svelte';
  import ClaudeAuthChip from './components/ClaudeAuthChip.svelte';
  import CodexAuthChip from './components/CodexAuthChip.svelte';
  import BazelPoolChip from './components/BazelPoolChip.svelte';
  import BuildsChip from './components/BuildsChip.svelte';
  import CodexLogin from './components/CodexLogin.svelte';
  import ClaudeLogin from './components/ClaudeLogin.svelte';
  import KeyChip from './components/KeyChip.svelte';
  import KeyUnlock from './components/KeyUnlock.svelte';
  import { nextUnlockPrompt } from './lib/keyunlock';
  import ForgeChip from './components/ForgeChip.svelte';
  import CloneChip from './components/CloneChip.svelte';
  import DesktopNotifyButton from './components/DesktopNotifyButton.svelte';
  import ThemeButton from './components/ThemeButton.svelte';
  import WhichKey from './components/WhichKey.svelte';
  import { touchOnly } from './lib/touch';

  // The in-app find belongs to one view: leaving it (another task, tab, PR, Rules, Repos) closes the bar and clears the highlights.
  let lastView = '';
  $effect(() => {
    const p = ui.prRef;
    const v = [ui.taskId, ui.tab, p ? `${p.forge}/${p.owner}/${p.repo}#${p.number}` : '', ui.prTab, ui.rulesOpen, ui.reposOpen, ui.forgeOpen].join('|');
    untrack(() => {
      if (v !== lastView && diffNav.find.open) closeFind();
      lastView = v;
    });
  });

  const matcher = new SequenceMatcher(bindings);
  let timer: ReturnType<typeof setTimeout> | undefined;
  // esc esc (outside text fields) interrupts. Not a keymap sequence: that would delay a single Esc.
  const doubleEsc = new DoubleKey(500);
  // ctrl-b ctrl-b (as in claude, text fields too) moves the open task's foreground work to the background.
  const doubleCtrlB = new DoubleKey(500);
  let tokenInput = $state('');
  // Which-key popup: the typed prefix and what each next key does. null = no sequence pending.
  let which = $state<{ keys: string; items: NextKey[] } | null>(null);
  function cancelPending() {
    clearTimeout(timer);
    matcher.reset();
    which = null;
  }

  const modalOpen = () => ui.palette.open || ui.help || ui.newTask.open || !!ui.confirm || !!ui.branchPrompt || !!ui.confirmReviewRemoval || ui.snooze.open || ui.claudeLogin || ui.codexLogin || !!ui.keyUnlock || !!ui.imageView;

  // An encrypted ssh key waits for its passphrase: ask once per key per page load, when no
  // other dialog is up ("Not now" leaves it to the header chip and the palette).
  const unlockPrompted = new Set<string>();
  $effect(() => {
    if (modalOpen() || ui.unauthorized) return;
    const k = nextUnlockPrompt(store.keys, unlockPrompted, ui.whoami.scope === 'mobile');
    if (k) {
      unlockPrompted.add(k);
      ui.keyUnlock = k;
    }
  });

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

  /** A modal was up when the current key event started (it may have closed itself by now). Registered here,
   * before any child mounts, so it runs ahead of the dialogs' own capture listeners that close on Esc. */
  let modalAtKeydown = false;
  const onKeydownCapture = () => (modalAtKeydown = modalOpen());
  window.addEventListener('keydown', onKeydownCapture, true);
  onDestroy(() => window.removeEventListener('keydown', onKeydownCapture, true));

  function onKeydown(e: KeyboardEvent) {
    const key = normalizeKey(e);
    if (!key) return;
    // The second ctrl-b of a pair still does what one does (outside text fields the list toggles back, so the
    // pair leaves it as it was); it also moves foreground commands / subagents to the background.
    if (key === 'ctrl-b') {
      if (!e.repeat && !modalOpen() && doubleCtrlB.hit(performance.now())) fire('task.background', e);
    } else doubleCtrlB.reset();
    // Real Control (not Cmd) over a text field is line editing (ctrl-w/u/k/y/a/e/...): see lib/lineedit.ts.
    // Cmd-K / Cmd-N below still work from text fields.
    const lineEditKey = isTyping(e.target) && isTextFieldCtrlKey(e);
    if (lineEditKey) return;
    // ctrl-k / cmd-k works everywhere, including inside text fields and modals.
    if (key === 'ctrl-k') {
      e.preventDefault();
      cancelPending();
      if (ui.palette.open) ui.palette.open = false;
      else openPalette('all');
      return;
    }
    // cmd-n / ctrl-n: new task, from anywhere (even text fields) unless a modal is up.
    if (key === 'ctrl-n' && !modalOpen()) {
      e.preventDefault();
      cancelPending();
      fire('task.new', e);
      return;
    }
    // cmd-f in a text field (composer, comment editor, ...) opens the in-app find too. Real ctrl-f is line editing
    // there (handled above); a find bar already focused handles its own cmd-f (select-all) and prevents default.
    if (key === 'ctrl-f' && e.metaKey && isTyping(e.target) && !e.defaultPrevented && !modalOpen()) {
      cancelPending();
      fire('find.open', e);
      return;
    }
    if (modalOpen()) {
      if (key === 'esc' || (key === '?' && ui.help && !isTyping(e.target))) {
        // modals handle their own esc; help closes here
        if (ui.help) { ui.help = false; e.preventDefault(); }
      }
      if (key === 'esc') doubleEsc.reset();
      return;
    }
    // An Esc something else used (a modal closing itself, a menu or find bar it closed) or a held-down
    // Esc repeating does nothing more here, and never counts toward the double-Esc interrupt.
    if (key === 'esc' && (modalAtKeydown || e.defaultPrevented || e.repeat)) {
      doubleEsc.reset();
      return;
    }
    if (isTyping(e.target)) return;
    const tag = (e.target as HTMLElement | null)?.tagName;
    // A focused control keeps enter / space, except space on a list row (focused after a click): there it is
    // the leader key, so `space w` and friends work right after clicking a row (enter still opens it).
    const listRow = key === 'space' && !!(e.target as HTMLElement | null)?.closest?.('[data-listrow]');
    if ((tag === 'BUTTON' || tag === 'A' || tag === 'SUMMARY') && (key === 'enter' || key === 'space') && !listRow) return;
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
    // Esc in a subagent's view goes back to its task, and never counts toward the interrupt (backing
    // out of a nested subagent with Esc Esc must not stop the agent).
    if (key === 'esc' && ui.agent && ui.tab === 'transcript' && ui.focus === 'pane') {
      doubleEsc.reset();
      e.preventDefault();
      closeAgent();
      return;
    }
    if (key === 'esc') {
      if (doubleEsc.hit(performance.now()) && fire('task.interrupt.esc', e)) return;
    } else doubleEsc.reset();

    clearTimeout(timer);
    const r = matcher.feed(key, activeScopes(), (id) => REGISTRY.get(id)?.when?.() ?? true);
    if (r.kind === 'match') {
      which = null;
      fire(r.command, e);
    } else if (r.kind === 'pending') {
      e.preventDefault();
      which = {
        keys: r.keys.join(' '),
        items: nextKeys(r.keys, r.candidates, (id) => shortLabel(id), (id) => REGISTRY.get(id)?.when?.() ?? true),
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
  /** The profile chip: back to this daemon's list (closing any open task); at the list already, to its top. */
  function goHome() {
    if (ui.mobilePane || ui.taskId || ui.prRef) closePane();
    else listEl?.querySelector<HTMLElement>('[data-list-scroll]')?.scrollTo({ top: 0, behavior: 'smooth' });
  }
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

  // iOS: the on-screen keyboard shrinks the visual viewport but not the layout viewport (and may scroll the page).
  // Track the visual height so the composer stays above the keyboard; --app-h falls back to 100dvh.
  onMount(() => installCopyCode(() => toast('Could not copy to the clipboard', 'error')));
  onMount(() => {
    const stop = startSync();
    const vv = window.visualViewport;
    let off = () => {};
    if (vv) {
      const upd = () => {
        const kb = window.innerHeight - vv.height - vv.offsetTop > 80;
        document.documentElement.style.setProperty('--app-h', kb ? `${Math.round(vv.height)}px` : '100dvh');
        if (kb || window.scrollY) window.scrollTo(0, 0);
      };
      vv.addEventListener('resize', upd);
      vv.addEventListener('scroll', upd);
      off = () => { vv.removeEventListener('resize', upd); vv.removeEventListener('scroll', upd); };
    }
    return () => { off(); stop(); };
  });
</script>

<svelte:window onkeydown={onKeydown} onpointerdown={() => which && cancelPending()} />

<div class="app" class:show-pane={ui.mobilePane} class:list-hidden={ui.listHidden} class:dragging
  style:--list-w={ui.listW ? `min(${ui.listW}px, 60vw)` : undefined}>
  <header class="topbar">
    {#if hostApp() === 'ios' && hostProfile()}
      <!-- The profile name is this daemon's home (its list); the icon next to it leaves for the host list. -->
      <button class="ghost host-hosts" onclick={editProfiles} title="All hosts" aria-label="All hosts">
        <svg viewBox="0 0 16 16" aria-hidden="true"><rect x="2" y="2.5" width="12" height="4.5" rx="1.2" /><rect x="2" y="9" width="12" height="4.5" rx="1.2" /><path d="M4.5 4.75h.01M4.5 11.25h.01" /></svg>
      </button>
      <button class="ghost host-chip" onclick={goHome} title={`${hostProfile()} home`} aria-label={`${hostProfile()} home`}>
        <span>{hostProfile()}</span>
      </button>
    {/if}
    <button class="ghost sidebar-toggle" class:on={!ui.listHidden} onclick={() => setListHidden(!ui.listHidden)}
      title={ui.listHidden ? 'Show the list (⌘B)' : 'Hide the list (⌘B)'} aria-label={ui.listHidden ? 'Show the list' : 'Hide the list'} aria-pressed={!ui.listHidden}>
      <svg viewBox="0 0 16 16" aria-hidden="true"><rect x="1.75" y="2.75" width="12.5" height="10.5" rx="2" /><path d="M6 3v10" />{#if !ui.listHidden}<path class="fill" d="M2.5 3.5h3v9h-3z" />{/if}</svg>
    </button>
    <span class="logo">orochi</span>
    {#if hostApp() !== 'ios' && hostProfile() && hostProfile() !== 'local'}<span class="chip profile" title={`Connected through profile ${hostProfile()}`}>{hostProfile()}</span>{/if}
    {#if mock}<span class="chip warn" title="In-memory fake backend">mock</span>{/if}
    <span class="conn" class:ok={ui.conn === 'open'} title={`events: ${ui.conn}`} role="img" aria-label={`Event stream ${ui.conn}`}></span>
    <span class="spacer"></span>
    <CloneChip />
    <ClaudeAuthChip />
    <CodexAuthChip />
    <BazelPoolChip />
    <BuildsChip />
    <KeyChip />
    <DrainChip />
    <ForgeChip />
    <DesktopNotifyButton />
    <button class="ghost palette" onclick={() => openPalette('all')} title="Command palette (⌘K)" aria-label="Search and commands">
      <svg class="show-sm" viewBox="0 0 16 16" aria-hidden="true"><circle cx="7" cy="7" r="4.5" /><path d="m10.5 10.5 3.5 3.5" /></svg>
      <span class="hide-sm">Search</span> <kbd class="hide-sm">⌘K</kbd>
    </button>
    <button class="primary" onclick={() => startNewTask()} title="New task (n)">+ <span class="hide-sm">New task</span></button>
    <span class="hide-sm"><ThemeButton /></span>
    <button class="ghost hide-sm" onclick={() => (ui.help = true)} title="Keybindings (?)" aria-label="Keybindings">?</button>
  </header>

  <aside class="list" class:focused={ui.focus === 'list'} aria-label="Work list" bind:this={listEl}>
    <ListPanel />
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions, a11y_no_noninteractive_tabindex -->
    <div class="resizer" role="separator" aria-orientation="vertical" aria-label="Resize list (arrow keys; shift for larger steps; double-click resets)"
      aria-valuemin={MIN_W} aria-valuenow={Math.round(ui.listW ?? listEl?.offsetWidth ?? MIN_W)} tabindex="0"
      onpointerdown={dragStart} onpointermove={dragMove} onpointerup={dragEnd} onpointercancel={dragEnd}
      ondblclick={() => setListW(null)} onkeydown={resizeKey}></div>
  </aside>
  <!-- A click or tap anywhere in the open pane gives it the keyboard: its scoped keys (report, diff) then work
       even when the list had focus (Esc, then a click on a tab). -->
  <main class="pane" onpointerdown={() => { if ((ui.taskId || ui.prRef || ui.rulesOpen || ui.reposOpen || ui.forgeOpen) && ui.focus !== 'pane') ui.focus = 'pane'; }}><TaskPane /></main>
  {#if diffNav.find.open && inDomFindView()}<PaneFind />{/if}

  <footer class="status">
    <span class="dim"><kbd>j</kbd><kbd>k</kbd> move <kbd>⏎</kbd> open <kbd>esc</kbd> back <kbd>n</kbd> new <kbd>g</kbd> go <kbd>space</kbd> actions <kbd>⌘K</kbd> palette <kbd>?</kbd> help</span>
    <span class="spacer"></span>
    <DrainChip full />
    <ForgeChip full />
  </footer>
</div>

{#if which && which.items.length > 0 && !touchOnly()}<WhichKey keys={which.keys} items={which.items} />{/if}
{#if ui.palette.open}<Palette />{/if}
{#if ui.help}<HelpOverlay />{/if}
{#if ui.newTask.open}<NewTask />{/if}
{#if ui.picker.open}<SettingsPicker />{/if}
{#if ui.confirm}<ConfirmDone />{/if}
{#if ui.archiveGroup}<ConfirmArchiveGroup />{/if}
{#if ui.branchPrompt}<ConfirmBranch />{/if}
{#if ui.confirmDelete}<ConfirmDelete />{/if}
{#if ui.confirmPrune}<ConfirmPrune />{/if}
{#if ui.confirmReviewRemoval}<ConfirmReviewRemoval />{/if}
{#if ui.snooze.open}<SnoozePicker />{/if}
{#if ui.claudeLogin}<ClaudeLogin />{/if}
{#if ui.codexLogin}<CodexLogin />{/if}
{#if ui.keyUnlock}<KeyUnlock />{/if}
{#if ui.imageView}<ImageViewer />{/if}

{#if ui.unauthorized && !mock}
  <div class="overlay"><div class="modal narrow">
    <h3>Access token required</h3>
    <p class="dim">The daemon rejected the request (401). Paste a session token from <code>orochi session new --client browser</code>, or run <code>orochi open</code> again. The token is kept in memory only, so reloading this page asks again.</p>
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
    background: var(--bg-panel);
    box-shadow: 0 1px 0 var(--border);
    position: relative; z-index: 5;
  }
  .app.list-hidden { grid-template-columns: minmax(0, 1fr); grid-template-areas: 'top' 'pane' 'status'; }
  .app.list-hidden .list { display: none; }
  .sidebar-toggle { padding: 4px 6px; margin-left: -4px; color: var(--fg-dim); display: inline-grid; place-items: center; }
  .sidebar-toggle svg { width: 16px; height: 16px; fill: none; stroke: currentColor; stroke-width: 1.4; }
  .sidebar-toggle svg .fill { fill: currentColor; stroke: none; opacity: 0.35; }
  .sidebar-toggle:hover { color: var(--fg-title); }
  .host-chip { display: inline-flex; align-items: center; min-height: 44px; max-width: 9.5rem; padding: 0 var(--sp-2); color: var(--accent); font-weight: 600; }
  .host-chip span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .host-hosts { display: grid; place-items: center; width: 40px; min-height: 44px; padding: 0; margin-left: -6px; color: var(--fg-dim); }
  .host-hosts svg { width: 18px; height: 18px; fill: none; stroke: currentColor; stroke-width: 1.5; stroke-linecap: round; stroke-linejoin: round; }
  .logo { font-weight: 650; font-size: var(--fs-md); letter-spacing: 0.02em; color: var(--fg-title); margin-right: var(--sp-1); }
  .conn { width: 7px; height: 7px; border-radius: 50%; background: var(--err); }
  .conn.ok { background: var(--ok); }
  .spacer { flex: 1; }
  .list { grid-area: list; border-right: 1px solid var(--border); overflow: hidden; min-height: 0; background: var(--bg-panel); position: relative; box-shadow: inset 0 2px 0 transparent; }
  .list.focused { box-shadow: inset 0 2px 0 var(--accent); }
  .resizer {
    position: absolute; top: 0; bottom: 0; right: 0; width: 7px; cursor: col-resize; z-index: 6; touch-action: none;
    background: transparent; transition: background-color var(--ease);
  }
  .resizer:hover, .resizer:focus-visible, .dragging .resizer { background: color-mix(in srgb, var(--accent) 55%, transparent); }
  .resizer:focus-visible { outline: none; }
  .dragging { cursor: col-resize; user-select: none; }
  .pane { grid-area: pane; overflow: hidden; min-width: 0; min-height: 0; }
  .status {
    grid-area: status;
    background: var(--bg-panel);
    box-shadow: 0 -1px 0 var(--border);
    padding: 0 var(--sp-3);
    display: flex; align-items: center; gap: var(--sp-2);
    font-size: var(--fs-xs); white-space: nowrap; overflow: hidden;
  }
  .status kbd { margin-right: 2px; }
  .status .dim kbd:not(:first-child) { margin-left: var(--sp-2); }
  .dim { color: var(--fg-ghost); }
  .status kbd { background: transparent; color: var(--fg-faint); padding: 0 3px; }
  .chip { font-size: var(--fs-xs); font-weight: 600; padding: 0 8px; line-height: 18px; border-radius: var(--r-pill); color: var(--fg-dim); background: var(--ctl); }
  .chip.profile { color: var(--accent); background: var(--accent-soft); }
  .chip.warn { color: var(--warn); background: var(--warn-soft); }

  .show-sm { display: none; }
  .palette svg { width: 18px; height: 18px; fill: none; stroke: currentColor; stroke-width: 1.6; stroke-linecap: round; vertical-align: middle; }
  @media (max-width: 800px) {
    .app { height: var(--app-h, 100dvh); }
    .topbar { padding: env(safe-area-inset-top) max(var(--sp-2), env(safe-area-inset-right)) 0 max(var(--sp-3), env(safe-area-inset-left)); gap: var(--sp-1); overflow: hidden; }
    .topbar :global(button) { min-height: 44px; min-width: 44px; }
    .show-sm { display: inline; }
    .logo, .topbar .chip { display: none; }
    .topbar :global(.hide-sm) { display: none; }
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
