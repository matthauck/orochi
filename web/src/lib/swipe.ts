// Swipe a list row left with a finger to act on it (archive / unarchive a task), like a mail app:
// a partial swipe opens the row on an action button, a long one does the action at once.
// Mouse and pen pointers are ignored: the desktop has `space A` and the task pane's buttons.

/** Movement (px) before the gesture picks an axis; a vertical one is left to the scroller. */
export const SWIPE_SLOP = 10;
/** Width (px) of the action button a partial swipe leaves showing. */
export const SWIPE_REVEAL = 92;
/** Share of the row's width a release must pass to act without the tap. */
export const SWIPE_FULL_FRACTION = 0.55;

/** The axis a drag of (dx, dy) has settled on, or null while it is still inside the slop. */
export function swipeAxis(dx: number, dy: number, slop = SWIPE_SLOP): 'x' | 'y' | null {
  if (Math.hypot(dx, dy) < slop) return null;
  return Math.abs(dx) > Math.abs(dy) ? 'x' : 'y';
}

/** Offset (px) past which letting go acts at once, for a row `width` px wide. */
export const fullDistance = (width: number, reveal = SWIPE_REVEAL): number => Math.max(reveal * 1.6, width * SWIPE_FULL_FRACTION);

/** The row's offset (px, between -width and 0) for a drag that started at `base` and moved `dx`. */
export const swipeOffset = (base: number, dx: number, width: number): number => Math.min(0, Math.max(-width, base + dx));

/** What letting go at offset `off` does: snap shut, stay open on the button, or act. */
export function swipeRelease(off: number, reveal: number, full: number): 'close' | 'open' | 'commit' {
  const d = -off;
  if (d >= full) return 'commit';
  return d >= reveal / 2 ? 'open' : 'close';
}

export interface SwipeParams {
  /** False: the row does not swipe (a PR row, no task behind it). */
  enabled: boolean;
  onCommit: () => void;
}

const easeOut = (t: number) => 1 - (1 - t) ** 3;
const reducedMotion = () => typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches;

/** Run `frame(v)` from `from` to `to` over `ms` (eased); resolves at the end. */
function tween(from: number, to: number, ms: number, frame: (v: number) => void): Promise<void> {
  if (ms <= 0 || reducedMotion() || typeof requestAnimationFrame !== 'function') {
    frame(to);
    return Promise.resolve();
  }
  return new Promise((done) => {
    const t0 = performance.now();
    const step = (now: number) => {
      const t = Math.min(1, (now - t0) / ms);
      frame(from + (to - from) * easeOut(t));
      if (t < 1) requestAnimationFrame(step);
      else done();
    };
    requestAnimationFrame(step);
  });
}

/** The one row left open on its button: a touch anywhere else closes it. */
let openRow: { node: HTMLElement; close: () => void } | null = null;
if (typeof window !== 'undefined') {
  window.addEventListener('pointerdown', (e) => {
    if (openRow && !openRow.node.contains(e.target as Node)) openRow.close();
  }, true);
}

/** Svelte action: swipe the row left to reveal the action button (tap it to act), or far left to act at once.
 * While moved the row has `swiping` (plus `armed` past the act-at-once point) and `--swipe` (its offset in px). */
export function swipeRow(node: HTMLElement, params: SwipeParams) {
  let p = params;
  let id: number | null = null;
  let x0 = 0;
  let y0 = 0;
  let axis: 'x' | 'y' | null = null;
  let base = 0; // offset when the drag began (-reveal on an open row)
  let off = 0;
  let width = 0;
  let full = 0;
  let busy = false; // animating
  let swallowClick = false;

  const paint = (v: number) => {
    off = v;
    node.style.setProperty('--swipe', `${v}px`);
    node.classList.toggle('swiping', v < 0);
    node.classList.toggle('armed', full > 0 && -v >= full);
  };
  const settle = async (to: number) => {
    busy = true;
    await tween(off, to, 180, paint);
    busy = false;
    if (to === 0) {
      if (openRow?.node === node) openRow = null;
      node.style.removeProperty('--swipe');
    } else openRow = { node, close: () => void settle(0) };
  };
  const act = async () => {
    if (openRow?.node === node) openRow = null;
    busy = true;
    // Slide the content off, hold on the action for a beat, fold the row shut, then act.
    await tween(off, -width, 160, paint);
    await new Promise((r) => setTimeout(r, reducedMotion() ? 0 : 110));
    const h = node.getBoundingClientRect().height;
    node.style.overflow = 'hidden';
    await tween(h, 0, 180, (v) => (node.style.height = `${v}px`));
    p.onCommit();
    // A row the list keeps (archived tasks shown, an unarchive) comes back shut.
    setTimeout(() => {
      node.style.removeProperty('height');
      node.style.removeProperty('overflow');
      paint(0);
      node.style.removeProperty('--swipe');
      busy = false;
    }, 0);
  };

  const down = (e: PointerEvent) => {
    if (!p.enabled || busy || e.pointerType !== 'touch' || !e.isPrimary || id !== null) return;
    id = e.pointerId;
    x0 = e.clientX;
    y0 = e.clientY;
    axis = null;
    base = off;
    width = node.getBoundingClientRect().width;
    full = fullDistance(width);
  };
  const move = (e: PointerEvent) => {
    if (e.pointerId !== id) return;
    const dx = e.clientX - x0;
    if (!axis) {
      axis = swipeAxis(dx, e.clientY - y0);
      if (axis === 'y') {
        id = null;
        if (off < 0) void settle(0);
        return;
      }
      if (!axis) return;
      node.setPointerCapture?.(e.pointerId);
    }
    paint(swipeOffset(base, dx, width));
  };
  const up = (e: PointerEvent) => {
    if (e.pointerId !== id) return;
    id = null;
    if (axis === 'x') {
      // The lift that ends a swipe is not a click on the row.
      swallowClick = true;
      const r = swipeRelease(off, SWIPE_REVEAL, full);
      if (r === 'commit' && p.enabled) void act();
      else void settle(r === 'open' ? -SWIPE_REVEAL : 0);
    } else if (base < 0) {
      // A tap on an open row: on the button it acts, anywhere else it shuts the row.
      swallowClick = true;
      const rect = node.getBoundingClientRect();
      if (e.clientX >= rect.right - SWIPE_REVEAL && p.enabled) void act();
      else void settle(0);
    }
    axis = null;
  };
  const cancel = (e: PointerEvent) => {
    if (e.pointerId !== id) return;
    id = null;
    axis = null;
    if (!busy) void settle(off <= -SWIPE_REVEAL / 2 ? -SWIPE_REVEAL : 0);
  };
  const click = (e: MouseEvent) => {
    if (!swallowClick && !busy) return;
    swallowClick = false;
    e.preventDefault();
    e.stopImmediatePropagation();
  };
  // A click that never comes (the browser drops it after a drag) must not eat the next real tap.
  const clearSwallow = () => setTimeout(() => (swallowClick = false), 400);

  node.addEventListener('pointerdown', down);
  node.addEventListener('pointermove', move);
  node.addEventListener('pointerup', up);
  node.addEventListener('pointerup', clearSwallow);
  node.addEventListener('pointercancel', cancel);
  node.addEventListener('click', click, true);
  return {
    update(next: SwipeParams) {
      p = next;
      if (!p.enabled && off < 0 && !busy) void settle(0);
    },
    destroy() {
      if (openRow?.node === node) openRow = null;
      node.removeEventListener('pointerdown', down);
      node.removeEventListener('pointermove', move);
      node.removeEventListener('pointerup', up);
      node.removeEventListener('pointerup', clearSwallow);
      node.removeEventListener('pointercancel', cancel);
      node.removeEventListener('click', click, true);
    },
  };
}
