// PageUp / PageDown helpers shared by the global command and the modal lists.

/** Rows that fit in a scroll box (minus one for context), from the first matching row's height. */
export function pageRows(box: Element | null | undefined, rowSel: string, fallback = 8): number {
  const h = box?.querySelector<HTMLElement>(rowSel)?.offsetHeight || 0;
  if (!box || !h) return fallback;
  return Math.max(1, Math.floor(box.clientHeight / h) - 1);
}

export const isPageKey = (key: string) => key === 'PageDown' || key === 'PageUp';
