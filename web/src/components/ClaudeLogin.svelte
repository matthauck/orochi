<script lang="ts">
  import { onMount } from 'svelte';
  import { api, store, toast, ui } from '../lib/app.svelte';
  import { accountLine, loginActive } from '../lib/claudeauth';
  import { copyText } from '../lib/clipboard';

  // Sign the daemon host's `claude` in from here: the daemon runs `claude auth login`, this
  // shows its sign-in URL, and the code the sign-in page ends on is posted back to it.
  const s = $derived(store.claudeAuth);
  const flow = $derived(s?.login ?? null);
  let code = $state('');
  let busy = $state(false);
  let err = $state('');
  let codeEl: HTMLInputElement | undefined = $state();
  let startBtn: HTMLButtonElement | undefined = $state();
  let doneBtn: HTMLButtonElement | undefined = $state();
  // The sign-in finished while this dialog was open: nothing is left to do but close it. (The
  // daemon keeps a finished flow, so its state alone would also match when reopened later.)
  let wasActive = $state(false);
  const done = $derived(wasActive && flow?.state === 'succeeded');
  /** Only then is signing in the button to press. */
  const needsLogin = $derived(!s?.logged_in || !!s.expired || flow?.state === 'failed');

  onMount(() => (flow?.state === 'awaiting_code' ? codeEl : startBtn)?.focus());
  $effect(() => {
    if (loginActive(flow)) wasActive = true;
    if (flow?.state === 'awaiting_code') codeEl?.focus();
  });
  $effect(() => {
    if (done) doneBtn?.focus();
  });

  const close = () => (ui.claudeLogin = false);

  async function run(f: () => Promise<typeof store.claudeAuth>) {
    busy = true;
    err = '';
    try {
      store.claudeAuth = await f();
    } catch (e) {
      err = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }

  const start = (console = false) => { code = ''; void run(() => api.claudeLoginStart(console)); };
  const cancel = () => void run(() => api.claudeLoginCancel());

  async function submit(e: Event) {
    e.preventDefault();
    const c = code.trim();
    if (!c) { err = 'Paste the long code shown after you authorize'; return; }
    await run(() => api.claudeLoginCode(c, flow?.id));
    if (store.claudeAuth?.login?.state === 'succeeded') toast('Claude is signed in on the host');
  }

  async function copyUrl() {
    if (!flow?.url) return;
    try {
      await copyText(flow.url);
      toast('Sign-in link copied');
    } catch {
      toast('Could not copy the link', 'error');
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
  <div class="modal narrow" role="dialog" aria-modal="true" aria-labelledby="cl-title">
    <h3 id="cl-title">Claude on the host</h3>
    {#if s}
      <p class="acct" class:bad={!s.logged_in} class:warn={s.logged_in && s.expired}>{accountLine(s)}</p>
      {#if s.logged_in && s.login_expires_at}<p class="dim">Login {s.expired ? 'expired' : 'expires'} {new Date(s.login_expires_at).toLocaleString()}.</p>{/if}
    {:else}
      <p class="dim">Checking the login…</p>
    {/if}

    {#if flow?.state === 'starting'}
      <p class="dim">Starting <code>claude auth login</code>…</p>
    {:else if flow?.state === 'awaiting_code' || flow?.state === 'verifying'}
      <ol>
        <li>
          <a href={flow.url ?? undefined} target="_blank" rel="noopener noreferrer" class="open">Open the sign-in page</a>
          <button class="ghost small" type="button" onclick={copyUrl}>Copy link</button>
          <div class="dim">Any browser works, on any device.</div>
        </li>
        <li>
          Sign in{flow.console ? ' to the Anthropic Console' : ''}, then click <b>Authorize</b>
          <div class="dim">
            Signing in by email? The button in the email may open a page with a six-digit code: enter that in the
            tab where you typed your email, not here. If you get signed in but see no Authorize page, open the
            link from step 1 again in that browser.
          </div>
        </li>
        <li>
          <form onsubmit={submit}>
            <label for="cl-code">Paste the long code shown after you authorize</label>
            <div class="row">
              <input id="cl-code" type="text" bind:value={code} bind:this={codeEl} autocomplete="off" autocapitalize="off" spellcheck="false"
                placeholder="xxxx…#xxxx…" disabled={busy || flow.state === 'verifying'} />
              <button class="primary" type="submit" disabled={busy || flow.state === 'verifying'}>
                {flow.state === 'verifying' || busy ? 'Checking…' : 'Sign in'}
              </button>
            </div>
          </form>
        </li>
      </ol>
    {:else if done && flow}
      <p class="ok">{flow.message ?? 'Login successful.'}</p>
    {:else if flow?.state === 'failed'}
      <p class="bad msg">{flow.message ?? 'The login failed.'}</p>
    {/if}

    {#if !loginActive(flow) && !done}
      <p class="dim">{s?.logged_in ? 'Signing in again replaces the current login for every agent on this host.' : 'Agents on this host cannot run until Claude is signed in.'}</p>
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
        <button class="ghost" onclick={() => start(true)} disabled={busy} title="Sign in with an Anthropic Console account (API usage billing)">Use Console</button>
        <button class={needsLogin ? 'primary' : 'ghost'} bind:this={startBtn} onclick={() => start(false)} disabled={busy}>
          {busy ? 'Starting…' : flow?.state === 'failed' ? 'Try again' : s?.logged_in ? 'Sign in again' : 'Sign in'}
        </button>
      {/if}
    </div>
  </div>
</div>

<style>
  .acct { margin: 0 0 var(--sp-1); }
  .dim { color: var(--fg-dim); font-size: var(--fs-sm); }
  .ok { color: var(--ok); }
  .bad { color: var(--err); }
  .warn { color: var(--warn); }
  .msg { white-space: pre-wrap; word-break: break-word; }
  ol { padding-left: 1.2em; display: flex; flex-direction: column; gap: var(--sp-3); }
  .open { font-weight: 600; margin-right: 8px; }
  label { display: block; margin-bottom: 4px; }
  .row { display: flex; gap: 8px; align-items: center; }
  .row input { flex: 1; min-width: 0; }
  .row.end { justify-content: flex-end; margin-top: 12px; flex-wrap: wrap; }
  .small { font-size: var(--fs-xs); padding: 2px 6px; }
</style>
