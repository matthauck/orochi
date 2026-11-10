// DOM-text find for panes whose content is fully rendered (task transcript, PR overview, Rules, Repos).
// Pure parts: collect the visible text of a subtree into segments, search them with the diff find's matcher
// (smart case / regex / cap / time budget), map a match back to a DOM Range. Painting reuses the same
// `::highlight(find)` / `find-cur` registry as the diff find.

import { compileFinder, FIND_LIMIT, setFindPaint } from './difffind';

/** Text that reads as one run: adjacent text nodes under the same block element (inline markup does not split it). */
export interface Segment {
  /** The block element the run sits in (used for its on-screen position). */
  el: Element;
  nodes: Text[];
  /** Offset of each node's first char within `text`. */
  starts: number[];
  text: string;
  lower: string;
}
export interface DomIndex {
  segs: Segment[];
  /** Total characters indexed. */
  chars: number;
  /** Stopped at the size cap: later text is not searchable. */
  truncated: boolean;
}
export interface DomMatch {
  /** Index into `DomIndex.segs`. */
  seg: number;
  /** Character offsets in the segment's text, [start, end). */
  start: number;
  end: number;
}
export interface DomFindResult {
  matches: DomMatch[];
  capped: boolean;
  truncated: boolean;
  error: boolean;
}

/** Elements whose text is never searched (and whose subtree is skipped). */
const SKIP_TAGS = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'TEXTAREA', 'INPUT', 'SELECT', 'OPTION', 'SVG', 'CANVAS']);
/** Elements that end a text run (a match never spans two of them). */
const BLOCK_TAGS = new Set([
  'DIV', 'P', 'LI', 'UL', 'OL', 'PRE', 'H1', 'H2', 'H3', 'H4', 'H5', 'H6', 'BLOCKQUOTE', 'TABLE', 'THEAD', 'TBODY', 'TR', 'TD', 'TH',
  'SECTION', 'ARTICLE', 'HEADER', 'FOOTER', 'MAIN', 'ASIDE', 'NAV', 'DETAILS', 'SUMMARY', 'BUTTON', 'LABEL', 'DL', 'DT', 'DD', 'FIGURE',
  'FIGCAPTION', 'FORM', 'FIELDSET', 'HR', 'BR',
]);

/** Hard cap on indexed characters (a transcript of tens of MB is not worth a find index). */
export const DOM_FIND_MAX_CHARS = 16_000_000;

export interface CollectOpts {
  /** Extra subtrees to skip (the find bar is skipped by default via `.find`). */
  skip?: (el: Element) => boolean;
  maxChars?: number;
}

/** Is text under `el` invisible or unselectable (display: none, visibility: hidden, `user-select: none`)? */
function unsearchable(el: Element, cache: Map<Element, boolean>): boolean {
  const hit = cache.get(el);
  if (hit !== undefined) return hit;
  let bad = false;
  const view = el.ownerDocument.defaultView;
  const cv = (el as Element & { checkVisibility?: (o?: object) => boolean }).checkVisibility;
  if (typeof cv === 'function') bad = !cv.call(el, { visibilityProperty: true, checkVisibilityCSS: true });
  else if (el.parentElement && unsearchable(el.parentElement, cache)) bad = true;
  if (!bad && view) {
    const cs = view.getComputedStyle(el);
    const us = cs.userSelect || (cs as CSSStyleDeclaration & { webkitUserSelect?: string }).webkitUserSelect;
    if (us === 'none') bad = true;
    // Without checkVisibility, own display / visibility is all we can see (the parent chain was checked above).
    else if (typeof cv !== 'function' && (cs.display === 'none' || cs.visibility === 'hidden')) bad = true;
  }
  cache.set(el, bad);
  return bad;
}

/**
 * Walk the text of `root` in document order and group it into segments. Skips script/style, form fields, the find
 * bar (`.find`), `[hidden]`, `[data-nofind]`, invisible text and `user-select: none` text. One pass over the DOM:
 * call it when the DOM changed, never per keystroke.
 */
export function collectSegments(root: Element, o: CollectOpts = {}): DomIndex {
  const max = o.maxChars ?? DOM_FIND_MAX_CHARS;
  const segs: Segment[] = [];
  const cache = new Map<Element, boolean>();
  let chars = 0;
  let truncated = false;
  let cur: { el: Element; nodes: Text[]; starts: number[]; text: string } | null = null;
  let curBlock: Element | null = null;

  const flush = () => {
    if (cur && cur.text.length > 0) segs.push({ ...cur, lower: cur.text.toLowerCase() });
    cur = null;
    curBlock = null;
  };

  const visit = (el: Element, block: Element): void => {
    for (let n: ChildNode | null = el.firstChild; n && !truncated; n = n.nextSibling) {
      if (n.nodeType === 3) {
        const t = n as Text;
        const d = t.data;
        if (d.length === 0) continue;
        if (unsearchable(el, cache)) continue;
        if (cur && curBlock !== block) flush();
        if (!cur) {
          cur = { el: block, nodes: [], starts: [], text: '' };
          curBlock = block;
        }
        cur.nodes.push(t);
        cur.starts.push(cur.text.length);
        cur.text += d;
        chars += d.length;
        if (chars >= max) truncated = true;
      } else if (n.nodeType === 1) {
        const c = n as Element;
        if (SKIP_TAGS.has(c.tagName.toUpperCase())) continue;
        if (c.hasAttribute('hidden') || c.hasAttribute('data-nofind') || c.classList.contains('find')) continue;
        if (o.skip?.(c)) continue;
        if (BLOCK_TAGS.has(c.tagName)) {
          flush();
          visit(c, c);
          flush();
        } else visit(c, block);
      }
    }
  };
  visit(root, root);
  flush();
  return { segs, chars, truncated };
}

/** Every occurrence of `q` in the index, in document order. Capped and time-budgeted like the diff find. */
export function searchSegments(idx: DomIndex, q: string, o: { regex?: boolean; limit?: number; budgetMs?: number } = {}): DomFindResult {
  const none: DomFindResult = { matches: [], capped: false, truncated: false, error: false };
  const finder = compileFinder(q, !!o.regex);
  if (finder === 'empty') return none;
  if (finder === 'error') return { ...none, error: true };
  const limit = o.limit ?? FIND_LIMIT;
  const budget = o.budgetMs ?? 200;
  const out: DomMatch[] = [];
  const t0 = performance.now();
  let capped = false;
  let truncated = idx.truncated;
  for (let i = 0; i < idx.segs.length; i++) {
    const s = idx.segs[i]!;
    const ok = finder.scan(s.text, s.lower, (start, end) => {
      out.push({ seg: i, start, end });
      return out.length < limit;
    });
    if (!ok) {
      capped = true;
      break;
    }
    if ((i & 63) === 63 && performance.now() - t0 > budget) {
      truncated = true;
      break;
    }
  }
  return { matches: out, capped, truncated, error: false };
}

/** Which node of the segment holds character `pos` (as a start; `end` = true makes a node's end boundary belong to it). */
function locate(s: Segment, pos: number, end: boolean): { node: Text; off: number } | null {
  let lo = 0;
  let hi = s.nodes.length - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (s.starts[mid]! < pos || (!end && s.starts[mid]! === pos)) lo = mid;
    else hi = mid - 1;
  }
  const node = s.nodes[lo];
  if (!node) return null;
  return { node, off: pos - s.starts[lo]! };
}

/** The DOM Range of a match, or null when its text nodes have since left the document or changed length. */
export function matchRange(idx: DomIndex, m: DomMatch): Range | null {
  const s = idx.segs[m.seg];
  if (!s) return null;
  const a = locate(s, m.start, false);
  const b = locate(s, m.end, true);
  if (!a || !b || !a.node.isConnected || !b.node.isConnected) return null;
  if (a.off > a.node.length || b.off > b.node.length) return null;
  const r = a.node.ownerDocument.createRange();
  try {
    r.setStart(a.node, a.off);
    r.setEnd(b.node, b.off);
  } catch {
    return null;
  }
  return r;
}

const MAX_RANGES = 3000;

/**
 * Paint matches in segments near the viewport (one screen above and below) plus the current match. Reads layout, writes
 * only the highlight registry, so a MutationObserver cannot be re-triggered by it.
 */
export function paintDomMatches(idx: DomIndex, matches: DomMatch[], currentIndex: number): void {
  if (matches.length === 0) return setFindPaint([], []);
  const vh = globalThis.innerHeight || 800;
  const all: Range[] = [];
  const cur: Range[] = [];
  let lastSeg = -1;
  let near = false;
  for (let i = 0; i < matches.length; i++) {
    const m = matches[i]!;
    const isCur = i === currentIndex;
    if (m.seg !== lastSeg) {
      lastSeg = m.seg;
      const el = idx.segs[m.seg]?.el;
      const r = el?.isConnected ? el.getBoundingClientRect() : null;
      near = !!r && r.bottom >= -vh && r.top <= 2 * vh;
    }
    if (!isCur && (!near || all.length >= MAX_RANGES)) continue;
    const r = matchRange(idx, m);
    if (r) (isCur ? cur : all).push(r);
  }
  setFindPaint(all, cur);
}

/** Keep the match that was current (same text node and offset) current after a rebuild; else keep the old index (clamped). */
export function matchKey(idx: DomIndex, m: DomMatch | undefined): { node: Text; off: number } | null {
  const s = m && idx.segs[m.seg];
  return m && s ? locate(s, m.start, false) : null;
}
export function indexOfKey(idx: DomIndex, matches: DomMatch[], key: { node: Text; off: number } | null): number {
  if (!key) return -1;
  return matches.findIndex((m) => {
    const k = matchKey(idx, m);
    return !!k && k.node === key.node && k.off === key.off;
  });
}
