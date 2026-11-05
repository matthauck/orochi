<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { api, diffCtl, errMsg, store, toggleLayout, ui } from '../lib/app.svelte';
  import { fileSig, fileTree, isLive, refsFor } from '../lib/diffmodel';
  import type { DiffResponse, TaskView } from '../lib/types';
  import DiffFileView from './DiffFileView.svelte';

  let { task }: { task: TaskView } = $props();

  let data = $state<DiffResponse | null>(null);
  let error = $state<string | null>(null);
  let loading = $state(false);
  let activePath = $state<string | null>(null);
  let scroller: HTMLElement | undefined = $state();
  let narrow = $state(false);
  let showTree = $state(true);

  // ---- viewed state, persisted per task; invalidated when a file's change signature differs ----
  const vkey = () => `orch.viewed.${task.id}`;
  let viewed = $state<Record<string, string>>(load());
  function load(): Record<string, string> {
    try { return JSON.parse(localStorage.getItem(`orch.viewed.${task.id}`) ?? '{}'); } catch { return {}; }
  }
  function toggleViewed(path: string, sig: string) {
    if (viewed[path] === sig) delete viewed[path];
    else viewed[path] = sig;
    try { localStorage.setItem(vkey(), JSON.stringify(viewed)); } catch { /* ignore */ }
  }
  const isViewed = (path: string, sig: string) => viewed[path] === sig;

  // ---- fetching ----
  const refs = $derived(refsFor(ui.diff));
  const live = $derived(isLive(ui.diff));
  const version = $derived(live ? (store.diffVersion[task.id] ?? 0) : 0);
  let reqSeq = 0;
  let wholeLoaded = false;

  $effect(() => {
    const { from, to } = refs;
    version; // refetch on DiffChanged / turn_snapshotted while live
    const id = task.id;
    const my = ++reqSeq;
    untrack(() => { loading = true; });
    api.diff(id, { from, to }).then(
      (d) => {
        if (my !== reqSeq) return;
        data = d;
        error = null;
        loading = false;
        ui.diffFiles = d.files.map((f) => f.path);
        if (from === 'base' && to === 'live') wholeLoaded = true;
      },
      (e) => {
        if (my !== reqSeq) return;
        error = errMsg(e);
        loading = false;
        data = null;
        ui.diffFiles = [];
      },
    );
  });

  // Mark seen when leaving the whole-change view (so "since I looked" shows what changed after).
  $effect(() => {
    if (ui.diff.mode !== 'whole') return;
    const id = task.id;
    return () => {
      if (wholeLoaded) void api.markSeen(id).catch(() => {});
      wholeLoaded = false;
    };
  });

  // ---- navigation (DOM based so it works with any layout) ----
  function offsets(sel: string): Array<{ el: HTMLElement; top: number }> {
    if (!scroller) return [];
    const base = scroller.getBoundingClientRect().top;
    return [...scroller.querySelectorAll<HTMLElement>(sel)].map((el) => ({ el, top: el.getBoundingClientRect().top - base }));
  }
  function go(sel: string, dir: 1 | -1) {
    const o = offsets(sel);
    if (!o.length || !scroller) return;
    let t: { top: number } | undefined;
    if (dir === 1) t = o.find((x) => x.top > 8);
    else t = [...o].reverse().find((x) => x.top < -8) ?? o[0];
    if (t) scroller.scrollBy({ top: t.top - 2, behavior: 'smooth' });
  }
  function onScroll() {
    const o = offsets('[data-file]');
    let cur: string | null = o[0]?.el.dataset.file ?? null;
    for (const x of o) if (x.top <= 40) cur = x.el.dataset.file ?? cur;
    activePath = cur;
  }
  function scrollToFile(path: string) {
    const el = [...(scroller?.querySelectorAll<HTMLElement>('[data-file]') ?? [])].find((e) => e.dataset.file === path);
    if (el && scroller) scroller.scrollBy({ top: el.getBoundingClientRect().top - scroller.getBoundingClientRect().top - 2, behavior: 'smooth' });
  }

  onMount(() => {
    diffCtl.nextFile = () => go('[data-file]', 1);
    diffCtl.prevFile = () => go('[data-file]', -1);
    diffCtl.nextHunk = () => go('[data-hunk]', 1);
    diffCtl.prevHunk = () => go('[data-hunk]', -1);
    diffCtl.scrollToFile = scrollToFile;
    const mq = window.matchMedia('(max-width: 800px)');
    const upd = () => { narrow = mq.matches; showTree = !mq.matches; };
    upd();
    mq.addEventListener('change', upd);
    return () => {
      mq.removeEventListener('change', upd);
      for (const k of Object.keys(diffCtl)) delete (diffCtl as Record<string, unknown>)[k];
    };
  });

  let width = $state(1000);
  const layout = $derived(narrow || width < 700 ? 'unified' : ui.layout);
  const tree = $derived(data ? fileTree(data.files) : []);
  // Render files in tree order so scrolling / [f ]f / tree highlight all agree.
  const ordered = $derived(tree.flatMap((r) => (r.file ? [r.file] : [])));
  const nTurns = $derived(task.turn_count);
  const turnInfo = $derived(store.turns[task.id]?.find((t) => t.n === ui.diff.turn));
  const viewedCount = $derived(data ? data.files.filter((f) => isViewed(f.path, fileSig(f))).length : 0);

  function setMode(m: 'whole' | 'turn' | 'seen' | 'range') {
    if (m === 'turn') {
      ui.diff.mode = 'turn';
      ui.diff.turn = Math.max(1, Math.min(nTurns, ui.diff.turn || nTurns));
    } else if (m === 'range') {
      ui.diff.mode = 'range';
      ui.diff.rangeFrom = Math.min(ui.diff.rangeFrom, Math.max(0, nTurns - 1));
    } else ui.diff.mode = m;
  }
  const step = (d: number) => (ui.diff.turn = Math.max(1, Math.min(nTurns, ui.diff.turn + d)));
</script>

<div class="wrap">
  <div class="bar">
    <div class="seg" role="group" aria-label="Diff view">
      <button class:on={ui.diff.mode === 'whole'} onclick={() => setMode('whole')} title="base → live working tree">Whole change</button>
      <button class:on={ui.diff.mode === 'turn'} disabled={nTurns === 0} onclick={() => setMode('turn')} title="One turn: [t / ]t">Per turn</button>
      <button class:on={ui.diff.mode === 'seen'} onclick={() => setMode('seen')} title="Changes since you last looked">Since I looked</button>
      <button class:on={ui.diff.mode === 'range'} disabled={nTurns === 0} onclick={() => setMode('range')} title="Any two snapshots">Range</button>
    </div>

    {#if ui.diff.mode === 'turn' && nTurns > 0}
      <div class="stepper">
        <button class="ghost" onclick={() => step(-1)} disabled={ui.diff.turn <= 1} aria-label="Previous turn">‹</button>
        <span>turn {ui.diff.turn} / {nTurns}</span>
        <button class="ghost" onclick={() => step(1)} disabled={ui.diff.turn >= nTurns} aria-label="Next turn">›</button>
        {#if turnInfo?.summary}<span class="dim sum">{turnInfo.summary}</span>{/if}
      </div>
    {:else if ui.diff.mode === 'range'}
      <div class="stepper">
        <select bind:value={ui.diff.rangeFrom} aria-label="From">
          {#each Array.from({ length: nTurns }, (_, i) => i) as n}<option value={n}>{n === 0 ? 'base' : `turn ${n}`}</option>{/each}
        </select>
        →
        <select bind:value={ui.diff.rangeTo} aria-label="To">
          <option value={0}>live</option>
          {#each Array.from({ length: nTurns }, (_, i) => i + 1) as n}<option value={n}>{`turn ${n}`}</option>{/each}
        </select>
      </div>
    {/if}

    <span class="spacer"></span>
    {#if live}<span class="livebadge" title="Updates on DiffChanged events"><i></i>live</span>{/if}
    {#if data}<span class="stats dim">{data.stats.files} files <span class="a">+{data.stats.additions}</span> <span class="d">−{data.stats.deletions}</span> · {viewedCount} viewed</span>{/if}
    <button class="ghost hide-sm" onclick={() => (showTree = !showTree)} title="Toggle file tree">Files</button>
    <button class="ghost hide-sm" onclick={toggleLayout} title="Side-by-side / unified">{ui.layout === 'split' ? 'Split' : 'Unified'}</button>
  </div>

  <div class="main">
    {#if showTree && data && data.files.length > 0}
      <nav class="tree" aria-label="Changed files">
        {#each tree as r}
          {#if r.kind === 'dir'}
            <div class="dir mono" style="padding-left:{8 + r.depth * 12}px">{r.name}/</div>
          {:else if r.file}
            {@const f = r.file}
            <div class="tf" class:active={activePath === f.path} style="padding-left:{8 + r.depth * 12}px">
              <input type="checkbox" checked={isViewed(f.path, fileSig(f))} onchange={() => toggleViewed(f.path, fileSig(f))} aria-label="Viewed {f.path}" />
              <button class="ghost name mono" class:done={isViewed(f.path, fileSig(f))} onclick={() => scrollToFile(f.path)} title={f.path}>{r.name}</button>
              <span class="st st-{f.status}">{f.status[0].toUpperCase()}</span>
            </div>
          {/if}
        {/each}
      </nav>
    {/if}

    <div class="scroll" data-scroll bind:this={scroller} bind:clientWidth={width} onscroll={onScroll}>
      {#if error}
        <div class="msg err">{error}</div>
      {:else if !data}
        <div class="msg">Loading diff…</div>
      {:else if data.files.length === 0}
        <div class="msg">No changes in this view.</div>
      {:else}
        {#each ordered as f (f.path)}
          <DiffFileView file={f} {layout} viewed={isViewed(f.path, fileSig(f))} onToggleViewed={() => toggleViewed(f.path, fileSig(f))} />
        {/each}
      {/if}
    </div>
  </div>
</div>

<style>
  .wrap { display: flex; flex-direction: column; flex: 1; min-height: 0; }
  .bar { display: flex; align-items: center; gap: 10px; padding: 6px 12px; border-bottom: 1px solid var(--border); background: var(--bg-elev); flex-wrap: wrap; }
  .seg { display: inline-flex; border: 1px solid var(--border-strong); border-radius: 6px; overflow: hidden; }
  .seg button { border: 0; border-radius: 0; background: transparent; padding: 3px 10px; color: var(--fg-dim); }
  .seg button + button { border-left: 1px solid var(--border-strong); }
  .seg button.on { background: var(--accent); color: var(--accent-fg); }
  .stepper { display: flex; align-items: center; gap: 6px; font-size: 12px; }
  .sum { max-width: 260px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .spacer { flex: 1; }
  .dim { color: var(--fg-faint); }
  .stats { font-size: 11.5px; } .a { color: var(--ok); } .d { color: var(--err); }
  .livebadge { display: inline-flex; align-items: center; gap: 4px; font-size: 11px; color: var(--ok); }
  .livebadge i { width: 6px; height: 6px; border-radius: 50%; background: var(--ok); animation: p 1.6s ease-in-out infinite; }
  @keyframes p { 50% { opacity: 0.25; } }
  .main { flex: 1; display: flex; min-height: 0; }
  .tree { width: 230px; flex-shrink: 0; overflow-y: auto; border-right: 1px solid var(--border); background: var(--bg); padding: 6px 0; }
  .dir { color: var(--fg-faint); font-size: 11px; padding: 4px 8px 2px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .tf { display: flex; align-items: center; gap: 5px; padding-right: 8px; }
  .tf.active { background: var(--bg-sel); }
  .tf input { margin: 0; }
  .name { flex: 1; min-width: 0; text-align: left; padding: 1px 3px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; border: 0; }
  .name.done { color: var(--fg-faint); text-decoration: line-through; }
  .st { font: 700 9.5px var(--mono); color: var(--fg-faint); }
  .st-added { color: var(--ok); } .st-deleted { color: var(--err); } .st-modified { color: var(--accent); }
  .scroll { flex: 1; min-width: 0; overflow: auto; padding: 12px; }
  .msg { color: var(--fg-dim); padding: 30px; text-align: center; }
  .msg.err { color: var(--err); }
  @media (max-width: 800px) {
    .tree { position: absolute; z-index: 5; right: 0; width: 70%; height: 60%; box-shadow: var(--shadow); }
    .hide-sm { display: none; }
    .scroll { padding: 6px; }
    .seg button { padding: 3px 6px; font-size: 12px; }
  }
</style>
