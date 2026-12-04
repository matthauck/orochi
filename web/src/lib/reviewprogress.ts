// "How much is left to review" label for a diff's file count.

const files = (n: number) => `${n} file${n === 1 ? '' : 's'}`;

/** `33 files` before anything is viewed, `21 of 33 files left` while reviewing, `all 33 files viewed` at the end. */
export function reviewProgress(total: number, viewed: number): string {
  const v = Math.min(Math.max(viewed, 0), total);
  if (total === 0 || v === 0) return files(total);
  if (v === total) return total === 1 ? '1 file viewed' : `all ${total} files viewed`;
  return `${total - v} of ${files(total)} left`;
}
