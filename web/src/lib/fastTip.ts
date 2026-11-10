// `use:fastTip={text}`: a lightweight hover tooltip that appears after ~170ms (the native `title` takes ~1s).
// Shown only when the element's text is actually cut off (scrollWidth > clientWidth), unless `always` is set.
// The bubble is one fixed-position element on <body>, so no overflow:hidden ancestor clips it.

export interface FastTipOptions {
  text: string;
  /** Show even when the element is not truncated. */
  always?: boolean;
  delay?: number;
}

const DELAY = 170;
let bubble: HTMLDivElement | null = null;
let owner: HTMLElement | null = null;

function hide() {
  owner = null;
  if (bubble) {
    bubble.remove();
    bubble = null;
  }
  window.removeEventListener('scroll', hide, true);
  window.removeEventListener('pointerdown', hide, true);
  window.removeEventListener('keydown', hide, true);
}

/** Pure placement: below the anchor, flipped above when it would overflow the viewport, clamped to its edges. */
export function placeTip(anchor: { left: number; top: number; bottom: number }, tip: { w: number; h: number }, vp: { w: number; h: number }, gap = 4, margin = 8) {
  let top = anchor.bottom + gap;
  if (top + tip.h > vp.h - margin) top = Math.max(margin, anchor.top - gap - tip.h);
  const left = Math.max(margin, Math.min(anchor.left, vp.w - margin - tip.w));
  return { left, top };
}

function show(el: HTMLElement, text: string) {
  hide();
  const b = document.createElement('div');
  b.className = 'fast-tip mono';
  b.setAttribute('role', 'tooltip');
  b.textContent = text;
  document.body.appendChild(b);
  const r = el.getBoundingClientRect();
  const { left, top } = placeTip(r, { w: b.offsetWidth, h: b.offsetHeight }, { w: window.innerWidth, h: window.innerHeight });
  b.style.left = `${left}px`;
  b.style.top = `${top}px`;
  bubble = b;
  owner = el;
  window.addEventListener('scroll', hide, true);
  window.addEventListener('pointerdown', hide, true);
  window.addEventListener('keydown', hide, true);
}

export function fastTip(node: HTMLElement, opts: FastTipOptions | string) {
  let o: FastTipOptions = typeof opts === 'string' ? { text: opts } : opts;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const enter = () => {
    clearTimeout(timer);
    timer = setTimeout(() => {
      if (!o.text) return;
      if (o.always || node.scrollWidth > node.clientWidth) show(node, o.text);
    }, o.delay ?? DELAY);
  };
  const leave = () => {
    clearTimeout(timer);
    if (owner === node) hide();
  };
  node.addEventListener('mouseenter', enter);
  node.addEventListener('mouseleave', leave);
  return {
    update(next: FastTipOptions | string) {
      o = typeof next === 'string' ? { text: next } : next;
      if (owner === node && bubble) bubble.textContent = o.text;
    },
    destroy() {
      clearTimeout(timer);
      node.removeEventListener('mouseenter', enter);
      node.removeEventListener('mouseleave', leave);
      if (owner === node) hide();
    },
  };
}
