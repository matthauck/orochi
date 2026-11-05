// Line diff (LCS) -> api.md DiffResponse hunks. Used only by the mock backend.
import type { DiffFile, DiffHunk, DiffLine } from './types';

const CTX = 3;

function lcsOps(a: string[], b: string[]): Array<{ k: 'ctx' | 'add' | 'del'; a?: number; b?: number }> {
  const n = a.length,
    m = b.length;
  const dp: number[][] = Array.from({ length: n + 1 }, () => new Array<number>(m + 1).fill(0));
  for (let i = n - 1; i >= 0; i--)
    for (let j = m - 1; j >= 0; j--)
      dp[i][j] = a[i] === b[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
  const ops: Array<{ k: 'ctx' | 'add' | 'del'; a?: number; b?: number }> = [];
  let i = 0,
    j = 0;
  while (i < n && j < m) {
    if (a[i] === b[j]) ops.push({ k: 'ctx', a: i++, b: j++ });
    else if (dp[i + 1][j] >= dp[i][j + 1]) ops.push({ k: 'del', a: i++ });
    else ops.push({ k: 'add', b: j++ });
  }
  while (i < n) ops.push({ k: 'del', a: i++ });
  while (j < m) ops.push({ k: 'add', b: j++ });
  return ops;
}

export function diffFile(
  path: string,
  oldText: string | undefined,
  newText: string | undefined,
  language: string | null,
): DiffFile | null {
  if (oldText === newText) return null;
  const a = oldText === undefined || oldText === '' ? [] : oldText.split('\n');
  const b = newText === undefined || newText === '' ? [] : newText.split('\n');
  const ops = lcsOps(a, b);
  const changed = ops.map((o, i) => (o.k !== 'ctx' ? i : -1)).filter((i) => i >= 0);
  const hunks: DiffHunk[] = [];
  let additions = 0,
    deletions = 0;
  // group changes whose context windows overlap
  let gi = 0;
  while (gi < changed.length) {
    let start = changed[gi];
    let end = changed[gi];
    gi++;
    while (gi < changed.length && changed[gi] - end <= CTX * 2 + 1) end = changed[gi++];
    const from = Math.max(0, start - CTX);
    const to = Math.min(ops.length - 1, end + CTX);
    const lines: DiffLine[] = [];
    let oldStart = 0,
      newStart = 0,
      oldN = 0,
      newN = 0;
    for (let i = from; i <= to; i++) {
      const o = ops[i];
      const oldNo = o.a !== undefined ? o.a + 1 : null;
      const newNo = o.b !== undefined ? o.b + 1 : null;
      if (lines.length === 0) {
        oldStart = oldNo ?? (ops.slice(i).find((x) => x.a !== undefined)?.a ?? a.length) + (oldNo ? 0 : 1);
        newStart = newNo ?? (ops.slice(i).find((x) => x.b !== undefined)?.b ?? b.length) + (newNo ? 0 : 1);
      }
      if (o.k === 'ctx') lines.push({ kind: 'ctx', old: oldNo, new: newNo, text: a[o.a!] });
      else if (o.k === 'del') {
        lines.push({ kind: 'del', old: oldNo, new: null, text: a[o.a!] });
        deletions++;
      } else {
        lines.push({ kind: 'add', old: null, new: newNo, text: b[o.b!] });
        additions++;
      }
      if (o.k !== 'add') oldN++;
      if (o.k !== 'del') newN++;
    }
    hunks.push({
      old_start: oldStart,
      old_lines: oldN,
      new_start: newStart,
      new_lines: newN,
      header: '',
      lines,
    });
  }
  return {
    path,
    old_path: null,
    status: oldText === undefined ? 'added' : newText === undefined ? 'deleted' : 'modified',
    language,
    binary: false,
    additions,
    deletions,
    hunks,
  };
}
