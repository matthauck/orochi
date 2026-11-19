<script lang="ts">
  import { onMount } from 'svelte';
  import { api, store, toast, ui } from '../lib/app.svelte';
  import { copyText } from '../lib/clipboard';
  import { usedByText } from '../lib/keyunlock';

  // Ask for the passphrase of an encrypted ssh key the daemon holds (`/api/keys`). The daemon
  // decrypts it in memory only, so after a daemon restart it asks again.
  const k = $derived(store.keys.find((x) => x.key_file === ui.keyUnlock) ?? null);
  const locked = $derived(k?.state === 'locked');
  const mobile = $derived(ui.whoami.scope === 'mobile');
  let passphrase = $state('');
  let busy = $state(false);
  let err = $state('');
  let input: HTMLInputElement | undefined = $state();

  onMount(() => input?.focus());

  const close = () => {
    passphrase = '';
    ui.keyUnlock = null;
  };

  // Unlocked elsewhere (another tab or client), or the key went away: nothing left to ask.
  $effect(() => {
    if (!busy && k?.state !== 'locked' && k?.state !== 'unusable') close();
  });

  async function submit(e: Event) {
    e.preventDefault();
    if (!k || busy) return;
    if (!passphrase) { err = 'Enter the passphrase'; return; }
    busy = true;
    err = '';
    try {
      const st = await api.unlockKey(k.key_file, passphrase);
      const i = store.keys.findIndex((x) => x.key_file === st.key_file);
      if (i >= 0) store.keys[i] = st;
      toast('ssh key unlocked');
      close();
    } catch (e) {
      err = e instanceof Error ? e.message : String(e);
      passphrase = '';
      queueMicrotask(() => input?.focus());
    } finally {
      busy = false;
    }
  }

  async function copyPublic() {
    if (!k?.public_key) return;
    try {
      await copyText(k.public_key);
      toast('Public key copied');
    } catch {
      toast('Could not copy the public key', 'error');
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

{#if k}
  <div class="overlay" role="presentation" onmousedown={(e) => { if (e.target === e.currentTarget) close(); }}>
    <div class="modal narrow" role="dialog" aria-modal="true" aria-labelledby="ku-title">
      <h3 id="ku-title">{locked ? 'Unlock ssh key' : 'ssh key'}</h3>
      <p>
        <code>{k.key_file}</code>
        {#if k.fingerprint}<span class="dim fp">{k.fingerprint}</span>{/if}
      </p>
      <p>Used for {usedByText(k) || 'nothing right now'}.
        {#if locked}It is encrypted: enter its passphrase so orochi can use it.{/if}</p>
      {#if k.state === 'unusable'}
        <p class="bad">It cannot be loaded: {k.error}</p>
      {:else if mobile}
        <p class="dim">Unlock it from a desktop client: phones cannot unlock keys.</p>
      {:else}
        <form onsubmit={submit}>
          <!-- A username field (hidden) so password managers know whose passphrase this is. -->
          <input type="text" class="sr" autocomplete="username" value={k.key_file} readonly tabindex="-1" aria-hidden="true" />
          <label for="ku-pass">Passphrase</label>
          <div class="row">
            <input id="ku-pass" type="password" bind:value={passphrase} bind:this={input} autocomplete="current-password"
              autocapitalize="off" spellcheck="false" disabled={busy} />
            <button class="primary" type="submit" disabled={busy}>{busy ? 'Unlocking…' : 'Unlock'}</button>
          </div>
        </form>
      {/if}
      {#if err}<p class="bad" role="alert">{err}</p>{/if}
      <p class="dim">The key stays decrypted in the daemon's memory only, until it restarts.</p>
      <div class="row end">
        {#if k.public_key}<button class="ghost" onclick={copyPublic} title="To add it to your forge account">Copy public key</button>{/if}
        <button class="ghost" onclick={close}>Not now <kbd>esc</kbd></button>
      </div>
    </div>
  </div>
{/if}

<style>
  .dim { color: var(--fg-dim); font-size: var(--fs-sm); }
  .bad { color: var(--err); }
  code { word-break: break-all; }
  .fp { display: block; font-family: var(--mono, monospace); word-break: break-all; }
  label { display: block; margin-bottom: 4px; }
  .row { display: flex; gap: 8px; align-items: center; }
  .row input { flex: 1; min-width: 0; }
  .row.end { justify-content: flex-end; margin-top: 12px; }
  .sr { position: absolute; width: 1px; height: 1px; opacity: 0; pointer-events: none; }
</style>
