// Glue between the shared find state (`diffNav.find`) and the active pane's DOM (task transcript, PR overview, Rules,
// Repos). Like findhost.svelte.ts: typing only writes the query; the search runs once after a 120ms pause.
//
// Cost model: the text index is rebuilt only when the pane's DOM changed (MutationObserver, throttled to at most
// ~20% of the main thread: the next rebuild waits 4x the last one's duration, min 300ms) and only while a query is
// set. Rebuilds never scroll, focus or jump: the current match is re-found by text node, else its index is kept.
// Painting touches only segments near the viewport and is throttled on scroll.

import { untrack } from 'svelte';
import { diffNav } from './app.svelte';
import { clearFindPaint, stepIndex } from './difffind';
import { collectSegments, indexOfKey, matchKey, matchRange, paintDomMatches, searchSegments, type DomFindResult, type DomIndex } from './domfind';

const DEBOUNCE_MS = 120;
const SCROLL_PAINT_MS = 100;
const REBUILD_MIN_MS = 300;

/** The element whose text is searched: the active pane's scroll container. */
export const paneScroller = (): HTMLElement | null => document.querySelector<HTMLElement>('main.pane [data-scroll]');

/** Scroll `r` into the middle of `box` unless it is already comfortably visible. Pure geometry + one scrollTop write. */
export function scrollRangeIntoView(box: HTMLElement, r: Range, topMargin = 72, bottomMargin = 48): void {
  const rr = r.getBoundingClientRect();
  if (rr.width === 0 && rr.height === 0) return;
  const b = box.getBoundingClientRect();
  if (rr.top >= b.top + topMargin && rr.bottom <= b.bottom - bottomMargin) return;
  box.scrollTop += rr.top - (b.top + b.height / 2);
}

export function createDomFindHost() {
  let idx: DomIndex = { segs: [], chars: 0, truncated: false };
  let dirty = true;
  let result = $state.raw<DomFindResult>({ matches: [], capped: false, truncated: false, error: false });
  const matches = $derived(result.matches);
  const current = $derived(matches[diffNav.find.index]);

  const root = () => paneScroller();
  const rebuild = () => {
    const el = root();
    const t0 = performance.now();
    idx = el ? collectSegments(el) : { segs: [], chars: 0, truncated: false };
    dirty = false;
    return performance.now() - t0;
  };

  function go() {
    const m = matches[diffNav.find.index];
    const box = root();
    if (!m || !box) return;
    const r = matchRange(idx, m);
    if (r) scrollRangeIntoView(box, r);
    repaint(true);
  }
  function step(dir: 1 | -1) {
    if (!matches.length) return;
    diffNav.find.index = stepIndex(diffNav.find.index, matches.length, dir);
    go();
  }

  function publish(r: DomFindResult, jump: boolean, keep: number) {
    result = r;
    const f = diffNav.find;
    f.count = r.matches.length;
    f.capped = r.capped || r.truncated;
    f.error = r.error;
    if (jump) f.index = 0;
    else if (keep >= 0) f.index = keep;
    else if (f.index >= r.matches.length) f.index = Math.max(0, r.matches.length - 1);
    if (jump && r.matches.length) go();
  }

  // Search: debounced on query / mode changes. A dirty index is rebuilt first (one DOM walk per search, not per key).
  let lastQuery = '';
  let lastRegex = false;
  let searchNow: (jump: boolean) => void = () => {};
  $effect(() => {
    const open = diffNav.find.open;
    const q = diffNav.find.query;
    const regex = diffNav.find.regex;
    if (!open || q.trim().length === 0) {
      untrack(() => {
        lastQuery = q;
        lastRegex = regex;
        publish({ matches: [], capped: false, truncated: false, error: false }, false, -1);
      });
      return;
    }
    const changed = untrack(() => q !== lastQuery || regex !== lastRegex);
    const run = () =>
      untrack(() => {
        lastQuery = q;
        lastRegex = regex;
        if (dirty) rebuild();
        publish(searchSegments(idx, q, { regex }), changed, -1);
      });
    const timer = setTimeout(run, changed ? DEBOUNCE_MS : 0);
    return () => clearTimeout(timer);
  });

  // Re-run the current search over a fresh index (DOM changed), keeping the current match where possible.
  searchNow = () =>
    untrack(() => {
      const q = diffNav.find.query;
      if (!diffNav.find.open || q.trim().length === 0) return;
      const key = matchKey(idx, current);
      rebuild();
      const r = searchSegments(idx, q, { regex: diffNav.find.regex });
      publish(r, false, indexOfKey(idx, r.matches, key));
    });

  // Painting + DOM change tracking.
  let repaint: (immediate?: boolean) => void = () => {};
  $effect(() => {
    const open = diffNav.find.open;
    const pane = document.querySelector('main.pane');
    if (!open || !pane) return;
    let raf = 0;
    let paintTimer: ReturnType<typeof setTimeout> | undefined;
    let rebuildTimer: ReturnType<typeof setTimeout> | undefined;
    let last = 0;
    let cost = 0;
    const doPaint = () => {
      raf = 0;
      last = performance.now();
      paintDomMatches(idx, matches, diffNav.find.index);
      mo.takeRecords();
    };
    repaint = (immediate = false) => {
      if (raf) return;
      if (immediate) {
        clearTimeout(paintTimer);
        paintTimer = undefined;
        raf = requestAnimationFrame(doPaint);
        return;
      }
      if (paintTimer !== undefined) return;
      const wait = Math.max(0, SCROLL_PAINT_MS - (performance.now() - last));
      paintTimer = setTimeout(() => {
        paintTimer = undefined;
        if (!raf) raf = requestAnimationFrame(doPaint);
      }, wait);
    };
    const mo = new MutationObserver((recs) => {
      if (recs.every((r) => (r.target instanceof Element ? r.target : r.target.parentElement)?.closest('.find'))) return;
      dirty = true;
      if (rebuildTimer !== undefined) return;
      if (untrack(() => diffNav.find.query.trim().length === 0)) return;
      rebuildTimer = setTimeout(() => {
        rebuildTimer = undefined;
        const t0 = performance.now();
        searchNow(false);
        cost = performance.now() - t0;
        repaint(true);
      }, Math.max(REBUILD_MIN_MS, cost * 4));
    });
    mo.observe(pane, { childList: true, subtree: true, characterData: true });
    const onScroll = () => repaint();
    document.addEventListener('scroll', onScroll, { capture: true, passive: true });
    return () => {
      mo.disconnect();
      document.removeEventListener('scroll', onScroll, true);
      cancelAnimationFrame(raf);
      clearTimeout(paintTimer);
      clearTimeout(rebuildTimer);
      repaint = () => {};
    };
  });
  // New results / a stepped current match: repaint (no throttle).
  $effect(() => {
    matches;
    current;
    untrack(() => repaint(true));
  });
  $effect(() => () => clearFindPaint());

  return { step };
}
