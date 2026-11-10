// Glue between the shared find state (`diffNav.find`) and a files view (task Diff tab, PR Files tab).
// Call from a component's init: it owns matching, the highlight painting and stepping.

import { untrack } from 'svelte';
import { diffNav } from './app.svelte';
import { clearFindPaint, findMatches, paintMatches, stepIndex, type FindMatch } from './difffind';
import type { DiffFile } from './types';

export function createFindHost(o: {
  files: () => DiffFile[];
  /** Element containing the rendered files (highlights are painted under it). */
  root: () => HTMLElement | null | undefined;
  /** Bring a match into view: expand its file, move the cursor, scroll. */
  reveal: (m: FindMatch) => void | Promise<void>;
}) {
  const matches = $derived(diffNav.find.open ? findMatches(o.files(), diffNav.find.query) : []);

  $effect(() => {
    const n = matches.length;
    untrack(() => {
      diffNav.find.count = n;
      if (diffNav.find.index >= n) diffNav.find.index = 0;
    });
  });

  function go() {
    const m = matches[diffNav.find.index];
    if (m) void o.reveal(m);
  }
  function step(dir: 1 | -1) {
    if (!matches.length) return;
    diffNav.find.index = stepIndex(diffNav.find.index, matches.length, dir);
    go();
  }

  // Typing a new query jumps to its first match.
  let lastQuery = '';
  $effect(() => {
    const q = diffNav.find.query;
    const n = matches.length;
    untrack(() => {
      if (q === lastQuery) return;
      lastQuery = q;
      diffNav.find.index = 0;
      if (n) go();
    });
  });

  // Paint highlights; repaint when the rendered text nodes are replaced (syntax highlighter loads, layout flips, files expand).
  $effect(() => {
    const ms = matches;
    const cur = diffNav.find.index;
    const root = o.root();
    if (!root || ms.length === 0) {
      clearFindPaint();
      return;
    }
    let raf = 0;
    const paint = () => {
      cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => paintMatches(root, ms, cur));
    };
    paint();
    const mo = new MutationObserver(paint);
    mo.observe(root, { childList: true, subtree: true });
    return () => {
      mo.disconnect();
      cancelAnimationFrame(raf);
    };
  });
  $effect(() => () => clearFindPaint());

  return { step };
}
