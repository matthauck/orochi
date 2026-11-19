<script lang="ts">
  import { api, openKeyUnlock, openPr, pollNow, store, ui } from '../lib/app.svelte';
  import { activityText, eventText, octobotText } from '../lib/forgeevents';
  import { relTime } from '../lib/format';
  import { agoText } from '../lib/forgesync';
  import type { ForgeEventItem } from '../lib/types';

  const forges = $derived(store.forge.filter((f) => f.enabled));
  let events = $state<ForgeEventItem[] | null>(null);
  let failed = $state(false);
  let syncing = $state(false);

  async function load() {
    try {
      events = await api.forgeEvents({ limit: 200 });
      failed = false;
    } catch {
      failed = true;
    }
  }
  async function sync() {
    syncing = true;
    await pollNow();
    syncing = false;
  }
  // Refetch when any poll finishes (the status event carries a new last_poll_at).
  const sig = $derived(forges.map((f) => f.last_poll_at ?? '').join('|'));
  $effect(() => {
    sig;
    void load();
  });

  const resetAt = (r: string | null) => (r ? `resets ${new Date(r).toLocaleTimeString()}` : '');
</script>

<div class="forge" data-scroll>
  <header>
    <span class="grow"></span>
    <button disabled={syncing || forges.some((f) => f.polling)} onclick={() => void sync()}>Sync now</button>
  </header>

  {#each forges as f (f.id)}
    {@const o = octobotText(f)}
    <section class="card">
      <div class="line"><strong>{f.id}</strong>{' '}<span class="dim">{f.host}</span>{#if f.me}<span class="dim">{' · as @'}{f.me}</span>{/if}
        <span class="dim">{' · '}{f.pr_count} open PRs</span></div>
      <div class="line dim">
        {f.interval_secs === 0 ? 'manual sync' : `syncs every ${f.interval_secs}s`}
        · {f.polling ? 'syncing now' : f.last_poll_at ? `last synced ${agoText(relTime(f.last_poll_at, ui.now))}` : 'never synced'}
        {#if f.rate_limit}· rate limit {f.rate_limit.remaining.toLocaleString()}/{f.rate_limit.limit.toLocaleString()}{f.rate_limit.reset ? `, ${resetAt(f.rate_limit.reset)}` : ''}{/if}
      </div>
      <div class="line {o.tone}">{o.text}
        {#if f.octobot?.state === 'locked' && f.octobot.key_file && ui.whoami.scope !== 'mobile'}<button class="unlock" onclick={() => openKeyUnlock(f.octobot?.key_file)}>Unlock…</button>{/if}</div>
      {#if activityText(f)}<div class="line dim" title="Forge API traffic since the daemon started; hints are octobot and webhook change notices">{activityText(f)}</div>{/if}
      {#if f.last_error}<div class="line err">Last error: {f.last_error}</div>{/if}
      {#each f.poll_errors as e}<div class="line warn">{e.pr}: {e.message}</div>{/each}
    </section>
  {:else}
    <p class="dim">No forges are configured.</p>
  {/each}

  <h3>Recent events</h3>
  {#if events === null}
    <p class="dim">{failed ? 'Could not load events.' : 'Loading…'}</p>
  {:else if events.length === 0}
    <p class="dim">No forge events yet. Events appear after the first sync that sees a change.</p>
  {:else}
    <div class="events">
      {#each events as e (e.id)}
        <button class="ev ghost" onclick={() => openPr({ forge: e.forge, owner: e.owner, repo: e.repo, number: e.number })}>
          <span class="t dim" title={e.at}>{relTime(e.at, ui.now)}</span>
          <span class="what">{eventText(e)}</span>
          <span class="pr"><span class="mono">{e.repo}#{e.number}</span>{#if e.title}{'  '}<span class="dim">{e.title}</span>{/if}</span>
        </button>
      {/each}
    </div>
  {/if}
</div>

<style>
  .forge { flex: 1; overflow-y: auto; padding: 14px 18px 40px; min-height: 0; }
  header { display: flex; align-items: center; gap: 8px; }
  h3 { margin: 18px 0 6px; font-size: var(--fs-sm); color: var(--fg-dim); font-weight: 600; }
  .grow { flex: 1; }
  .dim { color: var(--fg-faint); }
  p.dim { font-size: var(--fs-xs); }
  .card { border-radius: var(--r-lg); padding: 8px 10px; margin: 8px 0; background: var(--bg-elev); }
  .line { font-size: var(--fs-sm); margin-top: 3px; }
  .unlock { font-size: var(--fs-xs); padding: 1px 8px; margin-left: 8px; }
  .ok { color: var(--ok); }
  .warn { color: var(--warn); }
  .err { color: var(--err); }
  .events { display: flex; flex-direction: column; }
  .ev { display: grid; grid-template-columns: 44px minmax(150px, 230px) 1fr; gap: 10px; text-align: left; padding: 4px 6px; font-size: var(--fs-sm); border-radius: var(--r-md, 4px); }
  .ev:hover { background: var(--bg-elev); }
  .t { font-size: var(--fs-xs); }
  .pr { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: pre; }
  @media (max-width: 800px) {
    .forge { padding: var(--sp-3) var(--sp-3) calc(40px + env(safe-area-inset-bottom)); overflow-x: hidden; }
    header button { flex: 1; }
    .line { overflow-wrap: anywhere; }
    .ev { grid-template-columns: 44px minmax(0, 1fr); min-height: 52px; align-items: start; padding: var(--sp-2) var(--sp-1); }
    .what { min-width: 0; overflow-wrap: anywhere; }
    .pr { grid-column: 2; white-space: normal; overflow-wrap: anywhere; }
  }
</style>
