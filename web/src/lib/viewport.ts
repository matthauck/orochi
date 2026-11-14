/**
 * Svelte action for full-height phone sheets: sizes the node to the *visual* viewport so the iOS keyboard
 * doesn't cover the bottom of the sheet (WKWebView keeps the layout viewport full height while it is up).
 * Only acts on phone widths; a no-op on desktop.
 */
export function fitVisualViewport(node: HTMLElement): { destroy(): void } {
  const vv = typeof window !== 'undefined' ? window.visualViewport : null;
  const mq = typeof window !== 'undefined' ? window.matchMedia?.('(max-width: 800px)') : undefined;
  if (!vv || !mq) return { destroy() {} };
  const apply = () => {
    if (!mq.matches) {
      node.style.removeProperty('--vv-h');
      node.style.removeProperty('--vv-top');
      return;
    }
    node.style.setProperty('--vv-h', `${vv.height}px`);
    node.style.setProperty('--vv-top', `${vv.offsetTop}px`);
  };
  apply();
  vv.addEventListener('resize', apply);
  vv.addEventListener('scroll', apply);
  return {
    destroy() {
      vv.removeEventListener('resize', apply);
      vv.removeEventListener('scroll', apply);
    },
  };
}
