<script lang="ts">
  // The task's terminal (Terminal tab): ghostty-web (Ghostty's VT parser as WebAssembly) on the daemon's pty,
  // over GET /api/tasks/:id/terminal. The shell starts the first time the tab opens and keeps running when the
  // tab, the pane or the window closes; reopening replays its recent output. Esc Esc leaves the terminal, and so
  // does the shell exiting.
  import { onDestroy, onMount } from 'svelte';
  import type { Terminal as GTerminal, FitAddon as GFitAddon } from 'ghostty-web';
  import type { TaskView } from '../lib/types';
  import { ui } from '../lib/app.svelte';
  import { DOUBLE_ESC_MS, EscPair, routeKey, terminalCtl, terminalUrl } from '../lib/terminal';
  import { hostTerminal, terminalFont } from '../lib/host';

  let { task }: { task: TaskView } = $props();

  let host: HTMLDivElement | undefined = $state();
  let status: 'loading' | 'connecting' | 'live' | 'exited' | 'error' = $state('loading');
  let message = $state('');
  let cwd = $state('');
  let focused = $state(false);

  let term: GTerminal | null = null;
  let fit: GFitAddon | null = null;
  let ws: WebSocket | null = null;
  let destroyed = false;
  let retry = 0;
  let retryTimer: ReturnType<typeof setTimeout> | undefined;
  const pair = new EscPair();
  /** A lone Esc waiting to reach the shell (see `routeKey`'s 'hold'). */
  let heldEsc: ReturnType<typeof setTimeout> | undefined;
  /** Replaying the held Esc through ghostty-web, which encodes it for the program's keyboard mode. */
  let replaying = false;
  const enc = new TextEncoder();

  function css(name: string, fallback: string): string {
    const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
    return v || fallback;
  }

  function theme() {
    return {
      background: css('--bg', '#1e2127'),
      foreground: css('--fg', '#abb2bf'),
      cursor: css('--accent', '#61afef'),
      selectionBackground: css('--sel-tint', 'rgba(97,175,239,0.3)'),
      black: '#3f4451', red: css('--err', '#e06c75'), green: css('--ok', '#98c379'), yellow: css('--warn', '#e5c07b'),
      blue: css('--accent', '#61afef'), magenta: css('--merged', '#c678dd'), cyan: css('--cyan', '#56b6c2'), white: '#d7dae0',
      brightBlack: '#5c6370', brightRed: '#ef7a83', brightGreen: '#a9d48a', brightYellow: '#f0cf8f',
      brightBlue: '#7cc0f5', brightMagenta: '#d58ee8', brightCyan: '#6fd0dc', brightWhite: '#ffffff',
    };
  }

  function dropEsc() {
    clearTimeout(heldEsc);
    heldEsc = undefined;
  }

  /** Send the held Esc to the shell now. */
  function flushEsc() {
    if (heldEsc === undefined) return;
    dropEsc();
    pair.reset();
    replaying = true;
    try {
      // Not bubbling: only ghostty-web's listener on the element sees it, never the app's key handler.
      host?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', code: 'Escape', keyCode: 27, cancelable: true }));
    } finally {
      replaying = false;
    }
  }

  function leave() {
    dropEsc();
    term?.blur();
    (document.activeElement as HTMLElement | null)?.blur?.();
    focused = false;
    ui.focus = 'pane';
  }

  function focusTerm() {
    if (status === 'exited') return connect();
    term?.focus();
  }

  /** Input goes as binary frames (text frames are control messages). */
  function send(data: string) {
    if (ws?.readyState === WebSocket.OPEN) ws.send(enc.encode(data));
  }

  function connect() {
    if (destroyed || !term) return;
    clearTimeout(retryTimer);
    ws?.close();
    status = 'connecting';
    message = '';
    const sock = new WebSocket(terminalUrl(task.id, term.cols, term.rows));
    sock.binaryType = 'arraybuffer';
    ws = sock;
    let exited = false;
    let opened = false;
    sock.onmessage = (ev) => {
      if (sock !== ws || !term) return;
      if (typeof ev.data === 'string') {
        let m: { type?: string; cwd?: string; code?: number };
        try { m = JSON.parse(ev.data); } catch { return; }
        if (m.type === 'ready') {
          opened = true;
          retry = 0;
          // The replay that follows redraws everything this client had. A full reset (RIS) plus clearing the
          // scrollback, not `term.reset()`: that frees ghostty-web's VT for a new one its selection manager never
          // sees, and does not force a full redraw, so a new shell drew over the old screen's leftovers.
          term.clearSelection();
          term.write('\x1bc\x1b[3J');
          cwd = m.cwd ?? '';
          status = 'live';
          if (ui.focus === 'pane') term.focus();
        } else if (m.type === 'exit') {
          exited = true;
          status = 'exited';
          // Keys go back to the app; `enter` (or `i`) on the tab starts a new shell.
          if (host?.contains(document.activeElement)) leave();
          message = `Shell exited${m.code !== undefined && m.code !== 0 ? ` (code ${m.code})` : ''}. Press enter for a new one.`;
        }
        return;
      }
      term.write(new Uint8Array(ev.data as ArrayBuffer));
    };
    // Dropped (daemon restart, fell behind on output, network): reconnect, with backoff. Refused outright
    // (task done, terminal disabled; the HTTP reason is not visible to a WebSocket) gives up sooner.
    sock.onclose = () => {
      if (sock !== ws || destroyed || exited) return;
      retry += opened ? 1 : 2;
      if (retry > 6) {
        status = 'error';
        message = 'Could not open the terminal (the task may be done, [shell] enabled = false, or 100 terminals are already open). Click to retry.';
        return;
      }
      status = 'connecting';
      retryTimer = setTimeout(connect, Math.min(250 * 2 ** retry, 5000));
    };
  }

  onMount(() => {
    void (async () => {
      try {
        const g = await import('ghostty-web');
        await g.init();
        if (destroyed || !host) return;
        term = new g.Terminal({
          // The Mac app passes the font of the user's own terminal (Ghostty); colors stay orochi's.
          ...terminalFont(hostTerminal(), css('--mono', 'ui-monospace, Menlo, monospace'), 13),
          cursorBlink: false,
          cursorStyle: 'bar',
          scrollback: 10000,
          theme: theme(),
        });
        fit = new g.FitAddon();
        term.loadAddon(fit);
        term.open(host);
        fit.fit();
        fit.observeResize();
        term.onData((d) => send(d));
        term.onResize(({ cols, rows }) => {
          if (ws?.readyState === WebSocket.OPEN) ws.send(JSON.stringify({ type: 'resize', cols, rows }));
        });
        term.attachCustomKeyEventHandler((e) => {
          if (e.type !== 'keydown' || replaying) return false;
          if (status === 'exited' && e.key === 'Enter') {
            connect();
            return true;
          }
          const route = routeKey(e, pair, performance.now());
          if (route === 'hold') {
            dropEsc();
            heldEsc = setTimeout(flushEsc, DOUBLE_ESC_MS);
            return true;
          }
          // Any other key sends a held Esc first, so `esc` then `b` still reaches the program in order.
          if (route !== 'leave') flushEsc();
          switch (route) {
            case 'leave':
              leave();
              return true;
            // Handled here = not encoded for the shell; it still bubbles to the app's key handler.
            case 'app':
              return true;
            case 'native':
            case 'term':
              return false;
          }
        });
        // The cursor blinks only while the terminal has the keyboard.
        const setFocused = (f: boolean) => {
          focused = f;
          if (term) term.options.cursorBlink = f;
        };
        host.addEventListener('focusin', () => setFocused(true));
        host.addEventListener('focusout', () => setFocused(false));
        // `open()` already focused it (no focusin reaches listeners added after).
        setFocused(host.contains(document.activeElement));
        terminalCtl.focus = focusTerm;
        connect();
      } catch (e) {
        status = 'error';
        message = `The terminal failed to load: ${e instanceof Error ? e.message : String(e)}`;
      }
    })();
  });

  onDestroy(() => {
    destroyed = true;
    clearTimeout(retryTimer);
    dropEsc();
    if (terminalCtl.focus === focusTerm) terminalCtl.focus = null;
    // Closing the connection leaves the shell running on the daemon.
    ws?.close();
    term?.dispose();
  });
</script>

<div class="wrap">
  <div class="bar">
    <span class="cwd mono" title={cwd}>{cwd}</span>
    <span class="hint">
      {#if status === 'loading' || status === 'connecting'}<span class="dim">Connecting…</span>
      {:else if focused}<kbd>esc</kbd> <kbd>esc</kbd> leaves the terminal
      {:else if status === 'live'}<kbd>i</kbd> or click to type{/if}
    </span>
  </div>
  <div class="term" class:dim={!focused} bind:this={host} onmousedown={() => (ui.focus = 'pane')} role="presentation"></div>
  {#if (status === 'exited' || status === 'error') && message}
    <button class="notice" onclick={() => { retry = 0; connect(); }}>{message}</button>
  {/if}
</div>

<style>
  .wrap { position: relative; display: flex; flex-direction: column; height: 100%; min-height: 0; background: var(--bg); }
  .bar { display: flex; align-items: center; gap: var(--sp-3); padding: 2px var(--sp-3); font-size: var(--fs-xs); color: var(--fg-dim); border-bottom: 1px solid var(--border); }
  .cwd { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-xs); }
  .hint { flex: none; }
  .dim { color: var(--fg-faint); }
  /* ghostty-web makes its container contenteditable to take keys; the browser's caret would show as a full-height
     bar beside the canvas. The terminal draws its own cursor. */
  .term { flex: 1; min-height: 0; padding: var(--sp-1) var(--sp-2); overflow: hidden; caret-color: transparent; }
  .term :global(*) { caret-color: transparent; }
  /* Without the keyboard the terminal greys out, so it is clear keys go to the app, not the shell. */
  .term :global(canvas) { transition: opacity var(--ease), filter var(--ease); }
  .term.dim :global(canvas) { opacity: 0.8; filter: grayscale(0.4); }
  .notice { position: absolute; left: 50%; bottom: var(--sp-4); transform: translateX(-50%); font-size: var(--fs-sm); padding: var(--sp-2) var(--sp-4); background: var(--bg-elev); box-shadow: var(--shadow-sm); border-radius: var(--r); color: var(--fg-title); }
</style>
