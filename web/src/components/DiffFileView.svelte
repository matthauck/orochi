<script lang="ts">
  import { untrack, type Snippet } from 'svelte';
  import { anchorKey, anchorOf, hiddenBefore, splitRows, type LineAnchor } from '../lib/diffmodel';
  import { escapeHtml } from '../lib/format';
  import { highlightLine, highlighterReady, loadHighlighter } from '../lib/highlight';
  import type { DiffFile, DiffLine } from '../lib/types';

  let {
    file,
    layout,
    viewed,
    onToggleViewed,
    lineExtras,
    hasExtras,
    lineClass,
  }: {
    file: DiffFile;
    layout: 'split' | 'unified';
    viewed: boolean;
    onToggleViewed: () => void;
    /**
     * M2 HOOK: render per-line extras (comment threads, draft editor) under a line.
     * Receives the line's anchor. Line selection (`v`) will mark rows via `data-anchor`.
     */
    lineExtras?: Snippet<[LineAnchor]>;
    /** Whether `lineExtras` has content for this anchor (avoids an empty row per line). */
    hasExtras?: (a: LineAnchor) => boolean;
    /** M2: 'cur' | 'sel' | '' for the line cursor / selected range. */
    lineClass?: (key: string) => string;
  } = $props();
  const lc = (key: string | undefined) => (key && lineClass ? lineClass(key) : '');
  const has = (a: LineAnchor | null) => !!a && !!lineExtras && (!hasExtras || hasExtras(a));

  let hlReady = $state(untrack(() => highlighterReady(file.language)));
  let collapsed = $state(false);
  $effect(() => {
    const lang = file.language;
    if (highlighterReady(lang)) {
      hlReady = true;
      return;
    }
    hlReady = false;
    loadHighlighter(lang).then((ok) => (hlReady = ok));
  });
  $effect(() => {
    // Viewed files fold away; unviewing reopens.
    collapsed = viewed;
  });

  const hl = (t: string) => (hlReady ? highlightLine(file.language, t) : escapeHtml(t));
  const sign = (l: DiffLine) => (l.kind === 'add' ? '+' : l.kind === 'del' ? '-' : ' ');
  const status: Record<string, string> = { added: 'A', modified: 'M', deleted: 'D', renamed: 'R' };
</script>

<section class="file" data-file={file.path} class:viewed>
  <header>
    <button class="ghost fold" onclick={() => (collapsed = !collapsed)} aria-label={collapsed ? 'Expand file' : 'Collapse file'}>{collapsed ? '▸' : '▾'}</button>
    <span class="st st-{file.status}">{status[file.status]}</span>
    <span class="path mono">{#if file.old_path}{file.old_path} → {/if}{file.path}</span>
    <span class="stat"><span class="a">+{file.additions}</span> <span class="d">−{file.deletions}</span></span>
    <label class="v"><input type="checkbox" checked={viewed} onchange={onToggleViewed} /> viewed</label>
  </header>

  {#if !collapsed}
    {#if file.binary}
      <div class="note">Binary file not shown.</div>
    {:else if file.hunks.length === 0}
      <div class="note">No textual changes.</div>
    {:else}
      {#each file.hunks as h, hi (h.old_start + ':' + h.new_start)}
        {@const gap = hiddenBefore(file, hi)}
        {#if gap > 0}<div class="gap">⋯ {gap} unchanged line{gap === 1 ? '' : 's'}</div>{/if}
        <div class="hunk" data-hunk>
          <div class="hh mono">@@ −{h.old_start},{h.old_lines} +{h.new_start},{h.new_lines} @@ {h.header}</div>
          <table class="lines {layout}">
            <tbody>
              {#if layout === 'unified'}
                {#each h.lines as l}
                  {@const a = anchorOf(file.path, l)}
                  <tr class="{l.kind} {a ? lc(anchorKey(a)) : ''}" data-anchor={a ? anchorKey(a) : undefined}>
                    <td class="no">{l.old ?? ''}</td>
                    <td class="no">{l.new ?? ''}</td>
                    <td class="code"><span class="sg">{sign(l)}</span>{@html hl(l.text)}</td>
                  </tr>
                  {#if lineExtras && a && has(a)}<tr class="extras"><td colspan="3">{@render lineExtras(a)}</td></tr>{/if}
                {/each}
              {:else}
                {#each splitRows(h) as r}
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
            </tbody>
          </table>
        </div>
      {/each}
    {/if}
  {:else}
    <div class="note dim">{viewed ? 'Marked viewed' : 'Collapsed'}</div>
  {/if}
</section>

<style>
  /* overflow: clip (not hidden) keeps the rounded corners without breaking the sticky header */
  .file { border: 1px solid var(--border); border-radius: 8px; margin: 0 0 14px; background: var(--bg-elev); overflow: clip; }
  header { display: flex; align-items: center; gap: 8px; padding: 4px 8px; min-height: 30px; box-sizing: border-box; background: var(--bg-sunk); border-bottom: 1px solid var(--border-strong); box-shadow: 0 1px 3px rgba(0, 0, 0, 0.18); position: sticky; top: var(--diff-sticky-top, 0px); z-index: 10; border-radius: 7px 7px 0 0; }
  /* Keep programmatic scrolls (scrollIntoView, focus) from landing under the sticky header. */
  .file :global([data-comment]), .file [data-anchor], .hh { scroll-margin-top: 36px; }
  .file.viewed header { color: var(--fg-dim); }
  .fold { padding: 0 6px; }
  .st { font: 700 var(--fs-xs) var(--mono); width: 16px; height: 16px; display: grid; place-items: center; border-radius: 3px; color: var(--bg); background: var(--fg-faint); }
  .st-added { background: var(--ok); } .st-deleted { background: var(--err); } .st-modified { background: var(--accent); }
  .path { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; direction: rtl; text-align: left; }
  .stat { font: var(--fs-xs) var(--mono); } .a { color: var(--ok); } .d { color: var(--err); }
  .v { font-size: var(--fs-xs); color: var(--fg-dim); display: flex; gap: 4px; align-items: center; cursor: pointer; white-space: nowrap; }
  .note { padding: 10px 14px; color: var(--fg-dim); } .note.dim { color: var(--fg-faint); font-size: var(--fs-sm); padding: 6px 14px; }
  .gap { background: var(--hunk-bg); color: var(--fg-faint); font: var(--fs-xs) var(--mono); padding: 2px 12px; border-top: 1px solid var(--border); border-bottom: 1px solid var(--border); }
  .hh { background: var(--hunk-bg); color: var(--fg-faint); padding: 2px 12px; font-size: var(--fs-xs); border-bottom: 1px solid var(--border); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  /* Off-screen hunks skip layout and paint until scrolled near: opening a very long diff stays cheap. */
  .hunk { overflow-x: auto; content-visibility: auto; contain-intrinsic-size: auto 240px; }
  table.lines { border-collapse: collapse; width: 100%; font: 12.5px/1.55 var(--mono); table-layout: fixed; }
  table.split td.code { width: calc(50% - 42px); }
  table.unified td.code { width: auto; }
  td.no { width: 42px; min-width: 42px; text-align: right; padding: 0 8px 0 4px; color: var(--fg-faint); user-select: none; vertical-align: top; font-size: var(--fs-xs); }
  td.code { white-space: pre-wrap; overflow-wrap: anywhere; padding: 0 8px; vertical-align: top; }
  .sg { display: inline-block; width: 1.2ch; color: var(--fg-faint); user-select: none; }
  tr.add td, td.add { background: var(--add-bg); }
  tr.del td, td.del { background: var(--del-bg); }
  td.empty { background: var(--bg-sunk); }
  table.split td.code + td.no { border-left: 1px solid var(--border); }
  tr.extras td { padding: 0; vertical-align: top; }
  tr.cur > td, tr.sel > td, td.code.cur, td.code.sel { background-image: linear-gradient(var(--sel-tint), var(--sel-tint)); }
  tr.cur > td.code, td.code.cur { outline: 1.5px solid var(--accent); outline-offset: -1.5px; }
  tr.cur > td:first-child, tr.sel > td:first-child, td.code.sel { box-shadow: inset 3px 0 0 var(--accent); }
  tr[data-anchor], td[data-anchor] { cursor: pointer; }
  @media (max-width: 800px) { td.no { width: 32px; min-width: 32px; } table.split td.code { width: calc(50% - 32px); } }
</style>
