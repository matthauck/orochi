<script lang="ts">
  import { untrack, type Snippet } from 'svelte';
  import { anchorKey, anchorOf, expandGap, fileSig, gapAt, gapLines, hiddenBefore, splitRows, type GapState, type LineAnchor } from '../lib/diffmodel';
  import { escapeHtml } from '../lib/format';
  import { highlightLine, highlighterReady, loadHighlighter } from '../lib/highlight';
  import type { DiffFile, DiffHunk, DiffLine } from '../lib/types';

  let {
    file,
    layout,
    viewed,
    onToggleViewed,
    collapsed,
    onToggleCollapsed,
    lineExtras,
    hasExtras,
    lineClass,
    expand,
    badge,
  }: {
    file: DiffFile;
    layout: 'split' | 'unified';
    viewed: boolean;
    onToggleViewed: () => void;
    /** Folded to its header (owned by the parent so the cursor, find and the tree can fold files too). */
    collapsed: boolean;
    onToggleCollapsed: () => void;
    /**
     * M2 HOOK: render per-line extras (comment threads) under a line.
     * Receives the line's anchor. Line selection (`v`) will mark rows via `data-anchor`.
     */
    lineExtras?: Snippet<[LineAnchor]>;
    /** Whether `lineExtras` has content for this anchor (avoids an empty row per line). */
    hasExtras?: (a: LineAnchor) => boolean;
    /** M2: 'cur' | 'sel' | '' for the line cursor / selected range. */
    lineClass?: (key: string) => string;
    /** Fetch new-side lines [start, end] of this file; enables the expand-context rows. */
    expand?: (path: string, start: number, end: number) => Promise<{ lines: string[]; total: number }>;
    /** Extra header content after the stats (e.g. "changed since viewed · show full"). */
    badge?: Snippet<[DiffFile]>;
  } = $props();
  const lc = (key: string | undefined) => (key && lineClass ? lineClass(key) : '');
  const has = (a: LineAnchor | null) => !!a && !!lineExtras && (!hasExtras || hasExtras(a));

  let hlReady = $state(untrack(() => highlighterReady(file.language)));
  $effect(() => {
    const lang = file.language;
    if (highlighterReady(lang)) {
      hlReady = true;
      return;
    }
    hlReady = false;
    loadHighlighter(lang).then((ok) => (hlReady = ok));
  });

  // ---- expand context: revealed lines per gap, fetched lazily, reset when the file's change moves ----
  let gaps = $state<Record<number, GapState>>({});
  let texts = $state<Record<number, string>>({});
  let total = $state<number | null>(null);
  let busy = $state(false);
  $effect(() => {
    fileSig(file);
    gaps = {};
    texts = {};
    total = null;
  });
  const stOf = (i: number): GapState => gaps[i] ?? { top: 0, bottom: 0 };
  async function grow(i: number, dir: 'up' | 'down' | 'all') {
    const g = gapAt(file, i, total);
    if (!g || !expand || busy) return;
    const step = expandGap(g, stOf(i), dir);
    if (!step) return;
    busy = true;
    try {
      const r = await expand(file.path, step.start, step.end);
      const t = { ...texts };
      r.lines.forEach((l, k) => (t[step.start + k] = l));
      texts = t;
      total = r.total;
      // Clamp to what the file really has (tail gap, or the file changed under us).
      const g2 = gapAt(file, i, r.total);
      const n = g2?.size ?? g.size ?? 0;
      const ns = step.state;
      gaps = { ...gaps, [i]: { top: Math.min(ns.top, n - ns.bottom), bottom: ns.bottom } };
    } catch {
      // leave the gap as it was; the expander stays clickable
    } finally {
      busy = false;
    }
  }
  const gapView = (i: number) => {
    const g = gapAt(file, i, total);
    return g ? { g, ...gapLines(g, stOf(i), (n) => texts[n]) } : null;
  };

  const hl = (t: string) => (hlReady ? highlightLine(file.language, t) : escapeHtml(t));
  const sign = (l: DiffLine) => (l.kind === 'add' ? '+' : l.kind === 'del' ? '-' : ' ');
  const status: Record<string, string> = { added: 'A', modified: 'M', deleted: 'D', renamed: 'R' };

  /** The header row is addressed as line 0 so the line cursor can sit on it. */
  const headerKey = $derived(`${file.path}:new:0`);
  // A click anywhere on the header folds the file, except on its own controls (checkbox, links, buttons).
  function onHeaderClick(e: MouseEvent) {
    if ((e.target as HTMLElement | null)?.closest('button, a, input, label, select, textarea')) return;
    if (window.getSelection()?.toString()) return;
    onToggleCollapsed();
  }
  function onHeaderKey(e: KeyboardEvent) {
    if (e.target === e.currentTarget && e.key === 'Enter') {
      e.preventDefault();
      onToggleCollapsed();
    }
  }
</script>

<section class="file" data-file={file.path} class:viewed>
  <!-- svelte-ignore a11y_no_noninteractive_element_to_interactive_role, a11y_no_noninteractive_tabindex -->
  <header class={lc(headerKey)} role="button" tabindex="0" aria-expanded={!collapsed} title={collapsed ? 'Click to expand' : 'Click to collapse'} onclick={onHeaderClick} onkeydown={onHeaderKey}>
    <button class="ghost fold" onclick={onToggleCollapsed} aria-label={collapsed ? 'Expand file' : 'Collapse file'}>{collapsed ? '▸' : '▾'}</button>
    <span class="st st-{file.status}">{status[file.status]}</span>
    <span class="path mono">{#if file.old_path}{file.old_path} → {/if}{file.path}</span>
    <span class="stat"><span class="a">+{file.additions}</span> <span class="d">−{file.deletions}</span></span>
    {#if badge}{@render badge(file)}{/if}
    <label class="v"><input type="checkbox" checked={viewed} onchange={onToggleViewed} /> viewed</label>
  </header>

  {#if !collapsed}
    {#if file.binary}
      <div class="note">Binary file not shown.</div>
    {:else if file.hunks.length === 0}
      <div class="note">No textual changes.</div>
    {:else}
      {#each file.hunks as h, hi (h.old_start + ':' + h.new_start)}
        {@render gapBlock(hi)}
        <div class="hunk" data-hunk>
          <div class="hh mono">@@ −{h.old_start},{h.old_lines} +{h.new_start},{h.new_lines} @@ {h.header}</div>
          <table class="lines {layout}"><tbody>{@render rows(h.lines)}</tbody></table>
        </div>
      {/each}
      {#if expand}{@render gapBlock(file.hunks.length)}{/if}
    {/if}
  {:else}
    <div class="note dim">{viewed ? 'Marked viewed' : 'Collapsed'}</div>
  {/if}
</section>

{#snippet rows(lines: DiffLine[])}
    {#if layout === 'unified'}
      {#each lines as l}
        {@const a = anchorOf(file.path, l)}
        <tr class="{l.kind} {a ? lc(anchorKey(a)) : ''}" data-anchor={a ? anchorKey(a) : undefined}>
          <td class="no">{l.old ?? ''}</td>
          <td class="no">{l.new ?? ''}</td>
          <td class="code"><span class="sg">{sign(l)}</span>{@html hl(l.text)}</td>
        </tr>
        {#if lineExtras && a && has(a)}<tr class="extras"><td colspan="3">{@render lineExtras(a)}</td></tr>{/if}
      {/each}
    {:else}
      {#each splitRows({ lines } as DiffHunk) as r}
        {@const la = r.left ? anchorOf(file.path, r.left) : null}
        {@const ra = r.right ? anchorOf(file.path, r.right) : null}
        <tr>
          <td class="no {r.left?.kind ?? 'empty'}">{r.left?.old ?? ''}</td>
          <td class="code {r.left?.kind ?? 'empty'} {la ? lc(anchorKey(la)) : ''}" data-anchor={la ? anchorKey(la) : undefined}>{#if r.left}{@html hl(r.left.text)}{/if}</td>
          <td class="no {r.right?.kind ?? 'empty'}">{r.right?.new ?? ''}</td>
          <td class="code {r.right?.kind ?? 'empty'} {ra ? lc(anchorKey(ra)) : ''}" data-anchor={ra ? anchorKey(ra) : undefined}>{#if r.right}{@html hl(r.right.text)}{/if}</td>
        </tr>
        {#if lineExtras && (has(la) || has(ra))}
          {#if la && ra && anchorKey(la) !== anchorKey(ra)}
            <tr class="extras"><td colspan="2">{#if has(la)}{@render lineExtras!(la)}{/if}</td><td colspan="2">{#if has(ra)}{@render lineExtras!(ra)}{/if}</td></tr>
          {:else}
            <tr class="extras"><td colspan="4">{#if ra && has(ra)}{@render lineExtras!(ra)}{:else if la && has(la)}{@render lineExtras!(la)}{/if}</td></tr>
          {/if}
        {/if}
      {/each}
    {/if}
{/snippet}

{#snippet gapBlock(i: number)}
  {@const v = gapView(i)}
  {#if v}
    {#if v.top.length}<div class="hunk"><table class="lines {layout}"><tbody>{@render rows(v.top)}</tbody></table></div>{/if}
    {#if v.remaining == null || v.remaining > 0}
      {#if expand}
        <div class="gap">
          {#if v.g.kind !== 'head'}<button class="ghost" disabled={busy} onclick={() => grow(i, 'down')}>↓ {Math.min(20, v.remaining ?? 20)} lines</button>{/if}
          {#if v.g.kind !== 'tail'}<button class="ghost" disabled={busy} onclick={() => grow(i, 'up')}>↑ {Math.min(20, v.remaining ?? 20)} lines</button>{/if}
          <button class="ghost" disabled={busy} onclick={() => grow(i, 'all')}>expand {v.remaining == null ? 'rest' : `all (${v.remaining})`}</button>
        </div>
      {:else}
        <div class="gap">⋯ {v.remaining} unchanged line{v.remaining === 1 ? '' : 's'}</div>
      {/if}
    {/if}
    {#if v.bottom.length}<div class="hunk"><table class="lines {layout}"><tbody>{@render rows(v.bottom)}</tbody></table></div>{/if}
  {/if}
{/snippet}

<style>
  /* overflow: clip (not hidden) keeps the rounded corners without breaking the sticky header */
  .file { border: 1px solid var(--border); border-radius: 10px; margin: 0 0 18px; background: var(--bg-elev); overflow: clip; }
  header { display: flex; align-items: center; gap: 8px; padding: 5px 10px; min-height: 34px; box-sizing: border-box; background: var(--bg-sunk); border-bottom: 1px solid var(--border); box-shadow: 0 1px 2px rgba(0, 0, 0, 0.08); position: sticky; top: var(--diff-sticky-top, 0px); z-index: 10; cursor: pointer; }
  header:hover { background: color-mix(in srgb, var(--bg-sunk) 85%, var(--bg-hover)); }
  header:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
  header.cur { background-image: linear-gradient(var(--sel-tint), var(--sel-tint)); box-shadow: inset 3px 0 0 var(--accent), 0 1px 2px rgba(0, 0, 0, 0.08); }
  /* Keep programmatic scrolls (scrollIntoView, focus) from landing under the sticky header. */
  .file :global([data-comment]), .file [data-anchor], .hh { scroll-margin-top: 44px; }
  .file.viewed header { color: var(--fg-dim); }
  .fold { padding: 0 6px; }
  .st { font: 700 var(--fs-xs) var(--mono); width: 16px; height: 16px; display: grid; place-items: center; border-radius: 3px; color: var(--bg); background: var(--fg-faint); }
  .st-added { background: var(--ok); } .st-deleted { background: var(--err); } .st-modified { background: var(--accent); }
  .path { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; direction: rtl; text-align: left; }
  .stat { font: var(--fs-xs) var(--mono); } .a { color: var(--ok); } .d { color: var(--err); }
  .v { font-size: var(--fs-xs); color: var(--fg-dim); display: flex; gap: 4px; align-items: center; cursor: pointer; white-space: nowrap; }
  .note { padding: 10px 14px; color: var(--fg-dim); } .note.dim { color: var(--fg-faint); font-size: var(--fs-sm); padding: 6px 14px; }
  .gap button { font: var(--fs-xs) var(--mono); color: var(--accent); padding: 0 8px; }
  .gap { background: var(--hunk-bg); color: var(--fg-faint); font: var(--fs-xs) var(--mono); padding: 3px 12px; border-top: 1px solid var(--border); border-bottom: 1px solid var(--border); }
  .hh { background: var(--hunk-bg); color: var(--fg-faint); padding: 3px 12px; font-size: var(--fs-xs); border-bottom: 1px solid var(--border); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  /* Off-screen hunks skip layout and paint until scrolled near: opening a very long diff stays cheap. */
  .hunk { overflow-x: auto; content-visibility: auto; contain-intrinsic-size: auto 240px; }
  table.lines { border-collapse: collapse; width: 100%; font: 12.5px/1.65 var(--mono); table-layout: fixed; }
  table.split td.code { width: calc(50% - 46px); }
  table.unified td.code { width: auto; }
  td.no { width: 46px; min-width: 46px; text-align: right; padding: 0 8px 0 4px; color: var(--fg-faint); opacity: 0.7; user-select: none; vertical-align: top; font-size: var(--fs-xs); }
  td.code { white-space: pre-wrap; overflow-wrap: anywhere; padding: 1px 12px; vertical-align: top; }
  .sg { display: inline-block; width: 1.2ch; color: var(--fg-faint); user-select: none; }
  /* Soft, translucent tints so the diff reads as text first (the base colours are the global --add-bg / --del-bg). */
  tr.add td, td.add { background: color-mix(in srgb, var(--add-bg) 62%, transparent); }
  tr.del td, td.del { background: color-mix(in srgb, var(--del-bg) 62%, transparent); }
  td.empty { background: color-mix(in srgb, var(--bg-sunk) 70%, transparent); }
  table.split td.code + td.no { border-left: 1px solid var(--border); }
  tr.extras td { padding: 0; vertical-align: top; }
  /* Line cursor: a quiet full-width tint plus an accent bar on the left. */
  tr.cur > td, tr.sel > td, td.code.cur, td.code.sel { background-image: linear-gradient(var(--sel-tint), var(--sel-tint)); }
  tr.cur > td:first-child, tr.sel > td:first-child, td.code.sel, td.code.cur { box-shadow: inset 3px 0 0 var(--accent); }
  tr[data-anchor], td[data-anchor] { cursor: pointer; }
  @media (max-width: 800px) { td.no { width: 34px; min-width: 34px; } table.split td.code { width: calc(50% - 34px); } .file { border-radius: 8px; } }
</style>
