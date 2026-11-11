// Width of the diff file tree, shared by the task Diff tab and the PR Files tab (persisted in localStorage).

export const TREE_MIN = 160;
export const TREE_DEFAULT = 230;
const KEY = 'orochi.treeWidth';

/** Clamp to [TREE_MIN, 50% of the container] (the minimum wins in a tiny container). */
export function clampTreeWidth(w: number, container: number): number {
  const max = Math.max(TREE_MIN, Math.floor(container * 0.5));
  return Math.round(Math.max(TREE_MIN, Math.min(max, w)));
}

export function loadTreeWidth(): number {
  try {
    const n = Number(localStorage.getItem(KEY));
    return Number.isFinite(n) && n >= TREE_MIN ? n : TREE_DEFAULT;
  } catch {
    return TREE_DEFAULT;
  }
}

/** Persist a width; `null` clears it back to the default. */
export function saveTreeWidth(w: number | null): void {
  try {
    if (w === null) localStorage.removeItem(KEY);
    else localStorage.setItem(KEY, String(w));
  } catch { /* storage blocked: the width just is not remembered */ }
}
