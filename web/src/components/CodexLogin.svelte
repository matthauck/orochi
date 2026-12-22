<script lang="ts">
  import { onMount } from 'svelte';
  import { api, store, toast, ui } from '../lib/app.svelte';
  import { accountLine, loginActive } from '../lib/codexauth';
  import { copyText } from '../lib/clipboard';

  // Sign the daemon host's `codex` in from here: the daemon starts a ChatGPT sign-in, this shows
  // its URL (and code), and the host's login updates by itself once it is done in the browser.
  const s = $derived(store.codexAuth);
  const flow = $derived(s?.login ?? null);
  let busy = $state(false);
  let err = $state('');
  let startBtn: HTMLButtonElement | undefined = $state();
  let doneBtn: HTMLButtonElement | undefined = $state();
  // As in ClaudeLogin: the sign-in finished while this dialog was open.
  let wasActive = $state(false);
  const done = $derived(wasActive && flow?.state === 'succeeded');
  /** Only then is signing in the button to press. */
  const needsLogin = $derived(!s?.logged_in || flow?.state === 'failed');

  onMount(() => startBtn?.focus());

  $effect(() => {
    if (loginActive(flow)) wasActive = true;
    if (done) doneBtn?.focus();
  });

  const close = () => (ui.codexLogin = false);

  async function run(f: () => Promise<typeof store.codexAuth>) {
    busy = true;
    err = '';
    try {
      store.codexAuth = await f();
    } catch (e) {
      err = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }

  const start = (method: 'device_code' | 'browser') => void run(() => api.codexLoginStart(method));
  const cancel = () => void run(() => api.codexLoginCancel());

  // Tell the user once it worked (the daemon pushes `codex_auth` when the sign-in completes).
  let was: string | undefined = undefined;
  $effect(() => {
    const now = flow?.state;
    if (now === 'succeeded' && was !== 'succeeded') toast('Codex is signed in on the host');
    was = now;
  });

  async function copy(text: string | null | undefined, what: string) {
    if (!text) return;
    try {
      await copyText(text);
      toast(`${what} copied`);
    } catch {
      toast(`Could not copy the ${what.toLowerCase()}`, 'error');
    }
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      close();
    }
  }
</script>

<svelte:window onkeydowncapture={onKey} />

<div class="overlay" role="presentation" onmousedown={(e) => { if (e.target === e.currentTarget) close(); }}>
  <div class="modal narrow" role="dialog" aria-modal="true" aria-labelledby="cx-title">
    <h3 id="cx-title">Codex on the host</h3>
    {#if s}
      <p class="acct" class:bad={s.available && !s.logged_in}>{accountLine(s)}</p>
    {:else}
      <p class="dim">Checking the login…</p>
    {/if}

    {#if flow?.state === 'starting'}
      <p class="dim">Starting the sign-in…</p>
    {:else if flow?.state === 'awaiting_sign_in'}
      <ol>
        <li>
          <a href={flow.url ?? undefined} target="_blank" rel="noopener noreferrer" class="open">Open the sign-in page</a>
          <button class="ghost small" type="button" onclick={() => copy(flow.url, 'Sign-in link')}>Copy link</button>
          <div class="dim">
            {flow.method === 'browser' ? 'Open it in a browser on the host itself: the sign-in finishes there.' : 'Any browser works, on any device.'}
          </div>
        </li>
        {#if flow.user_code}
          <li>
            Enter this code: <code class="code">{flow.user_code}</code>
            <button class="ghost small" type="button" onclick={() => copy(flow.user_code, 'Code')}>Copy</button>
            <div class="dim">This dialog updates by itself once you are signed in.</div>
          </li>
        {/if}
      </ol>
    {:else if done && flow}
      <p class="ok">{flow.message ?? 'Signed in.'}</p>
    {:else if flow?.state === 'failed'}
      <p class="bad msg">{flow.message ?? 'The sign-in failed.'}</p>
    {/if}

    {#if s?.available && !loginActive(flow) && !done}
      <p class="dim">{s.logged_in ? 'Signing in again replaces the current login for every Codex agent on this host.' : 'OpenAI models cannot run until Codex is signed in.'}</p>
    {/if}
    {#if err}<p class="bad msg" role="alert">{err}</p>{/if}

    <div class="row end">
      {#if loginActive(flow)}
        <button class="ghost" onclick={cancel} disabled={busy}>Cancel sign-in</button>
        <button class="ghost" onclick={close}>Hide <kbd>esc</kbd></button>
      {:else if done}
        <button class="primary" bind:this={doneBtn} onclick={close}>Done</button>
      {:else}
        <button class="ghost" onclick={close}>Close <kbd>esc</kbd></button>
        {#if s?.available}
          <button class="ghost" onclick={() => start('browser')} disabled={busy} title="Sign in with a browser on the host itself (no code to enter)">Browser on the host</button>
          <button class={needsLogin ? 'primary' : 'ghost'} bind:this={startBtn} onclick={() => start('device_code')} disabled={busy}>
            {busy ? 'Starting…' : flow?.state === 'failed' ? 'Try again' : s.logged_in ? 'Sign in again' : 'Sign in'}
          </button>
        {/if}
      {/if}
    </div>
  </div>
</div>

<style>
  .acct { margin: 0 0 var(--sp-1); }
  .dim { color: var(--fg-dim); font-size: var(--fs-sm); }
  .ok { color: var(--ok); }
  .bad { color: var(--err); }
  .msg { white-space: pre-wrap; word-break: break-word; }
  ol { padding-left: 1.2em; display: flex; flex-direction: column; gap: var(--sp-3); }
  .open { font-weight: 600; margin-right: 8px; }
  .code { font-size: var(--fs-lg, 1.1em); font-weight: 700; letter-spacing: 0.08em; margin: 0 6px; }
  .row { display: flex; gap: 8px; align-items: center; }
  .row.end { justify-content: flex-end; margin-top: 12px; flex-wrap: wrap; }
  .small { font-size: var(--fs-xs); padding: 2px 6px; }
</style>
