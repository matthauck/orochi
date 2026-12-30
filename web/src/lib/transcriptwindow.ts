// Which transcript blocks are in the DOM. A long task has thousands, and rendering them all costs hundreds of
// MB: only the newest are drawn, and earlier ones are added as the reader scrolls up to them.

/** Blocks drawn when a transcript opens, and after trimming. */
export const WINDOW_KEEP = 300;
/** Extra blocks allowed before trimming, so following a stream does not trim on every block. */
export const WINDOW_SLACK = 100;
/** Earlier blocks added at a time. */
export const WINDOW_STEP = 200;

/**
 * Index of the first block to draw, given the previous one (`null` before the first draw). It moves forward
 * only while `follow`ing the end: trimming above someone reading further up would shift the text under them.
 */
export function windowStart(prev: number | null, len: number, follow: boolean): number {
  const newest = Math.max(0, len - WINDOW_KEEP);
  if (prev === null) return newest;
  if (follow && len - prev > WINDOW_KEEP + WINDOW_SLACK) return newest;
  return Math.min(prev, newest);
}

/** Set by the transcript on screen: draw every block, for a jump to one that may not be drawn yet. */
export const transcriptCtl: { showAll: (() => Promise<void>) | null } = { showAll: null };
