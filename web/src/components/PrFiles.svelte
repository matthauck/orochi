<script lang="ts">
  import { untrack } from 'svelte';
  import { errMsg, loadPrFiles, prFilesCache, prFilesKey, toggleLayout, toggleShowResolved, ui } from '../lib/app.svelte';
  import { fileSig, type LineAnchor } from '../lib/diffmodel';
  import { relTime, renderMarkdown } from '../lib/format';
  import { prKey } from '../lib/reduce';
  import type { DiffFile, PrDiffResponse, PrRef, PrThread } from '../lib/types';
  import DiffFileView from './DiffFileView.svelte';

  let { ref, threads, headSha }: { ref: PrRef; threads: PrThread[]; headSha: string } = $props();

  const cached = untrack(() => prFilesCache.peek(prFilesKey(ref, headSha))) ?? null;
  let data = $state<PrDiffResponse | null>(cached);
  let error = $state<string | null>(null);
  let loading = $state(!cached);
  let q = $state('');
  let seq = 0;

  const key = $derived(prKey(ref));

  // Fetch when the PR or its head commit changes.
  $effect(() => {
    key;
    const sha = headSha;
    const my = ++seq;
    // Keyed by head sha, so a cached list is exact for that commit: show it at once and skip the request.
    const hit = prFilesCache.peek(prFilesKey(ref, sha));
    if (hit) {
      data = hit; error = null; loading = false;
      return;
    }
    loading = true;
    loadPrFiles(ref, sha).then(
      (d) => { if (my === seq) { data = d; error = null; loading = false; } },
      (e) => { if (my === seq) { error = errMsg(e); loading = false; } },
    );
  });

  // ---- viewed state, persisted per PR; a file's change signature invalidates it ----
  const vkey = () => `orch.prviewed.${key}`;
  const load = (): Record<string, string> => { try { return JSON.parse(localStorage.getItem(vkey()) ?? '{}'); } catch { return {}; } };
  let viewed = $state<Record<string, string>>(load());
  $effect(() => { key; viewed = load(); });
  function save() { try { localStorage.setItem(vkey(), JSON.stringify(viewed)); } catch { /* ignore */ } }
  const isViewed = (f: DiffFile) => viewed[f.path] === fileSig(f);
  function toggle(f: DiffFile) {
    if (isViewed(f)) delete viewed[f.path]; else viewed[f.path] = fileSig(f);
    save();
  }
  function markAll(on: boolean) {
    for (const f of shown) { if (on) viewed[f.path] = fileSig(f); else delete viewed[f.path]; }
    save();
  }

  const shown = $derived((data?.files ?? []).filter((f) => !q.trim() || f.path.toLowerCase().includes(q.trim().toLowerCase())));
  const viewedCount = $derived((data?.files ?? []).filter(isViewed).length);

  // ---- review threads shown under the lines they are about ----
  const byLine = $derived.by(() => {
    const m = new Map<string, PrThread[]>();
    for (const t of threads) {
      if (t.line == null) continue;
      const k = `${t.path}:new:${t.line}`;
      m.set(k, [...(m.get(k) ?? []), t]);
    }
    return m;
  });
  const anchorThreads = (a: LineAnchor) => byLine.get(`${a.path}:${a.side}:${a.line}`) ?? [];
  const hasExtras = (a: LineAnchor) => anchorThreads(a).length > 0;
  /** Resolved threads the user opened from their one-line stub. */
  let openThreadIds = $state<Record<string, boolean>>({});
  const resolvedCount = $derived(threads.filter((t) => t.is_resolved && t.line != null).length);
  const sinceTs = $derived(ui.prSeenBefore[key] ?? null);
  const isNew = (at: string) => !!sinceTs && at > sinceTs;

  function jump(path: string) {
    document.querySelector(`[data-file="${CSS.escape(path)}"]`)?.scrollIntoView({ block: 'start', behavior: 'smooth' });
  }
  const st: Record<string, string> = { added: 'A', modified: 'M', deleted: 'D', renamed: 'R' };
  const threadsIn = (path: string) => threads.filter((t) => t.path === path && !t.is_resolved).length;
</script>

{#snippet extras(a: LineAnchor)}
  {#each anchorThreads(a) as t (t.id)}
    {#if t.is_resolved && !ui.showResolved && !openThreadIds[t.id]}
      <button class="rstub" onclick={() => (openThreadIds[t.id] = true)} title="Resolved review thread; click to expand">✓ resolved · @{t.comments[0]?.author ?? '?'}</button>
    {:else}
    <div class="thr" class:resolved={t.is_resolved}>
      <div class="thh"><span class="dim">review thread{t.is_resolved ? ' · resolved' : ''}{t.is_outdated ? ' · outdated' : ''}</span></div>
      {#each t.comments as c (c.id)}
        <div class="cm"><strong>@{c.author}</strong> <span class="dim">{relTime(c.created_at, ui.now)} ago</span>{#if isNew(c.created_at)}<span class="new">new</span>{/if}
          <div class="md">{@html renderMarkdown(c.body)}</div></div>
      {/each}
    </div>
    {/if}
  {/each}
{/snippet}

<div class="files" data-pr-files>
  {#if loading && !data}
    <div class="state">Loading changed files…</div>
  {:else if error}
    <div class="state err">Could not load the diff: {error}</div>
  {:else if data}
    <div class="bar">
      <strong>{data.stats.files} file{data.stats.files === 1 ? '' : 's'}</strong>
      <span class="a mono">+{data.stats.additions}</span> <span class="d mono">−{data.stats.deletions}</span>
      <span class="dim">{viewedCount}/{data.files.length} viewed</span>
      <input class="q" type="text" placeholder="Filter files" bind:value={q} />
      <button class="ghost" onclick={() => markAll(true)} title="Mark the listed files viewed">Mark viewed</button>
      <button class="ghost" onclick={() => markAll(false)}>Unmark</button>
      {#if resolvedCount > 0}
        <button class="ghost" class:on={ui.showResolved} aria-pressed={ui.showResolved} onclick={toggleShowResolved} title="Resolved review threads are one-line stubs by default">{ui.showResolved ? 'Hide' : 'Show'} resolved ({resolvedCount})</button>
      {/if}
      <button class="ghost" onclick={toggleLayout} title="Toggle side-by-side / unified">{ui.layout === 'split' ? 'Unified' : 'Side by side'}</button>
    </div>
    {#if data.truncated}
      <div class="warn">Showing the first {data.files.length} of {data.stats.files} files. Open the PR on the forge for the rest.</div>
    {/if}
    {#if data.files.length > 1}
      <details class="index" open={data.files.length <= 12}>
        <summary>Files ({shown.length})</summary>
        {#each shown as f (f.path)}
          <button class="ghost row" class:done={isViewed(f)} onclick={() => jump(f.path)}>
            <span class="s s-{f.status}">{st[f.status]}</span>
            <span class="p mono">{f.old_path ? `${f.old_path} → ` : ''}{f.path}</span>
            {#if threadsIn(f.path)}<span class="tc" title="open review threads">{threadsIn(f.path)} 💬</span>{/if}
            <span class="mono n"><span class="a">+{f.additions}</span> <span class="d">−{f.deletions}</span></span>
          </button>
        {/each}
      </details>
    {/if}
    {#each shown as f (f.path)}
      <DiffFileView file={f} layout={ui.layout} viewed={isViewed(f)} onToggleViewed={() => toggle(f)} lineExtras={extras} {hasExtras} />
    {:else}
      <div class="state">{data.files.length ? 'No file matches the filter.' : 'The forge reports no changed files.'}</div>
    {/each}
  {/if}
</div>

<style>
  .files { padding-top: 6px; }
  .state { padding: 22px 4px; color: var(--fg-dim); }
  .state.err { color: var(--err); }
  .bar { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; margin-bottom: 8px; font-size: var(--fs-sm); }
  .q { flex: 1; min-width: 120px; max-width: 260px; }
  .warn { background: var(--bg-sunk); border: 1px solid var(--warn); color: var(--warn); border-radius: 6px; padding: 5px 10px; margin-bottom: 8px; font-size: var(--fs-sm); }
  .a { color: var(--ok); } .d { color: var(--err); }
  .dim { color: var(--fg-faint); font-size: var(--fs-sm); }
  .index { border: 1px solid var(--border); border-radius: 8px; margin-bottom: 12px; background: var(--bg-elev); padding: 4px 6px; }
  .index summary { cursor: pointer; font-size: var(--fs-sm); color: var(--fg-dim); padding: 2px 4px; }
  .row { display: flex; width: 100%; align-items: center; gap: 8px; text-align: left; padding: 1px 4px; font-size: var(--fs-sm); border-radius: 4px; }
  .row.done { opacity: 0.5; }
  .row:hover { background: var(--bg-hover); }
  .p { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .n { font-size: var(--fs-xs); }
  .tc { font-size: var(--fs-xs); color: var(--accent); }
  .s { font: 700 var(--fs-xs) var(--mono); width: 15px; height: 15px; display: grid; place-items: center; border-radius: 3px; color: var(--bg); background: var(--fg-faint); }
  .s-added { background: var(--ok); } .s-deleted { background: var(--err); } .s-modified { background: var(--accent); }
  .thr { margin: 4px 8px 6px 56px; border: 1px solid var(--border-strong); border-left: 3px solid var(--accent); border-radius: 6px; background: var(--bg-elev); padding: 6px 10px; font: var(--fs-sm)/1.45 var(--sans, inherit); white-space: normal; }
  .bar button.on { background: var(--bg-sel); }
  .rstub { display: block; margin: 1px 8px 2px 56px; padding: 0 6px; border: 0; background: transparent; color: var(--fg-faint); font: var(--fs-xs) var(--sans, inherit); cursor: pointer; text-align: left; }
  .rstub:hover { color: var(--ok); }
  .thr.resolved { opacity: 0.6; border-left-color: var(--fg-faint); }
  .thh { margin-bottom: 2px; }
  .cm + .cm { border-top: 1px solid var(--border); margin-top: 6px; padding-top: 6px; }
  .new { margin-left: 6px; font-size: var(--fs-xs); color: var(--accent); border: 1px solid var(--accent); border-radius: 8px; padding: 0 5px; }
  .md :global(p) { margin: 3px 0; }
  .md :global(pre) { background: var(--bg-sunk); padding: 6px 8px; border-radius: 5px; overflow-x: auto; }
</style>
