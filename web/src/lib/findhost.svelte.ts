// Glue between the shared find state (`diffNav.find`) and a files view (task Diff tab, PR Files tab).
// Call from a component's init: it owns matching, the highlight painting and stepping.
//
// Cost model: typing only writes `diffNav.find.query` (cheap). The search runs once after a 120ms pause, over a
// per-file text index built once per DiffFile. Painting only touches files near the viewport, is throttled on
// scroll / DOM churn, and never runs per keystroke.

import { untrack } from 'svelte';
import { diffNav } from './app.svelte';
import { clearFindPaint, groupByFile, paintMatches, searchFiles, stepIndex, type FindMatch, type FindResult } from './difffind';
import type { DiffFile } from './types';

const DEBOUNCE_MS = 120;
const SCROLL_PAINT_MS = 100;

export function createFindHost(o: {
  files: () => DiffFile[];
  /** Element containing the rendered files (highlights are painted under it). */
  root: () => HTMLElement | null | undefined;
  /** Bring a match into view: expand its file, move the cursor, scroll. */
  reveal: (m: FindMatch) => void | Promise<void>;
}) {
  let result = $state.raw<FindResult>({ matches: [], capped: false, truncated: false, error: false });
  const matches = $derived(result.matches);
  const byFile = $derived(groupByFile(matches));
  const current = $derived(matches[diffNav.find.index]);

  function go() {
    const m = matches[diffNav.find.index];
    if (m) void o.reveal(m);
  }
  function step(dir: 1 | -1) {
    if (!matches.length) return;
    diffNav.find.index = stepIndex(diffNav.find.index, matches.length, dir);
    go();
  }

  // Search: debounced on query / mode changes, immediate (next tick) when only the files changed.
  let lastQuery = '';
  let lastRegex = false;
  $effect(() => {
    const open = diffNav.find.open;
    const q = diffNav.find.query;
    const regex = diffNav.find.regex;
    const files = o.files();
    if (!open || q.trim().length === 0) {
      untrack(() => {
        lastQuery = q;
        lastRegex = regex;
        publish({ matches: [], capped: false, truncated: false, error: false }, false);
      });
      return;
    }
    const changed = untrack(() => q !== lastQuery || regex !== lastRegex);
    const timer = setTimeout(
      () =>
        untrack(() => {
          lastQuery = q;
          lastRegex = regex;
          publish(searchFiles(files, q, { regex }), changed);
        }),
      changed ? DEBOUNCE_MS : 0,
    );
    return () => clearTimeout(timer);
  });

  function publish(r: FindResult, jump: boolean) {
    result = r;
    const f = diffNav.find;
    f.count = r.matches.length;
    f.capped = r.capped || r.truncated;
    f.error = r.error;
    if (jump) f.index = 0;
    else if (f.index >= r.matches.length) f.index = 0;
    if (jump && r.matches.length) go();
  }

  // Paint highlights for what is on screen. Repaint (throttled) on scroll and when the rendered nodes change
  // (syntax highlighter loads, layout flips, files expand). Painting writes no DOM, and the observer ignores the
  // find bar and drops its own records, so it cannot feed itself.
  let repaint: (immediate?: boolean) => void = () => {};
  $effect(() => {
    const root = o.root();
    const has = matches.length > 0;
    if (!root || !has) {
      repaint = () => {};
      clearFindPaint();
      return;
    }
    let raf = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let last = 0;
    const doPaint = () => {
      raf = 0;
      last = performance.now();
      paintMatches(root, byFile, current);
      mo.takeRecords();
    };
    repaint = (immediate = false) => {
      if (raf) return;
      if (immediate) {
        clearTimeout(timer);
        timer = undefined;
        raf = requestAnimationFrame(doPaint);
        return;
      }
      if (timer !== undefined) return;
      const wait = Math.max(0, SCROLL_PAINT_MS - (performance.now() - last));
      timer = setTimeout(() => {
        timer = undefined;
        if (!raf) raf = requestAnimationFrame(doPaint);
      }, wait);
    };
    const mo = new MutationObserver((recs) => {
      if (recs.every((r) => (r.target instanceof Element ? r.target : r.target.parentElement)?.closest('.find'))) return;
      repaint();
    });
    mo.observe(root, { childList: true, subtree: true });
    const onScroll = () => repaint();
    document.addEventListener('scroll', onScroll, { capture: true, passive: true });
    repaint(true);
    return () => {
      mo.disconnect();
      document.removeEventListener('scroll', onScroll, true);
      cancelAnimationFrame(raf);
      clearTimeout(timer);
      repaint = () => {};
    };
  });
  // Stepping moves the current-match highlight: no throttle.
  $effect(() => {
    current;
    untrack(() => repaint(true));
  });
  $effect(() => () => clearFindPaint());

  return { step };
}
