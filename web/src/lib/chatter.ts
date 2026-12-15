// Messages between tasks' agents and "a subtask stopped" notices come in bursts (a parent with
// many subtasks hears from all of them at once). A run of them folds into one line in the
// transcript until opened; each one alone is drawn as its own compact line.
import { isMessageTaskTool } from './agentmsg';
import type { Block } from './transcriptblocks';

/** A run of this many or more chatter blocks in a row folds into one summary line. */
export const CHATTER_RUN = 2;

export type ChatterKind = 'in' | 'out' | 'stopped';

/** What a block is, if it is chatter: a message from / to another task, or a subtask-stopped notice. */
export function chatterKind(b: Block): ChatterKind | null {
  if (b.kind === 'tool') return isMessageTaskTool(b.use.name) ? 'out' : null;
  const e = b.e;
  if (e.type !== 'user_message' || e.withdrawn) return null;
  if (e.from_task) return 'in';
  if (e.notice === 'subtask_stopped') return 'stopped';
  return null;
}

export type ChatterRun = {
  /** Block indices, inclusive. */
  start: number;
  end: number;
  /** Messages in, messages out, subtasks stopped. */
  in: number;
  out: number;
  stopped: number;
  /** Task titles named in the run, in order of first appearance. */
  names: string[];
};

/**
 * Runs of at least `CHATTER_RUN` chatter blocks in a row, keyed by their first block's index.
 * `sameRun(i, j)` may refuse to join two neighbouring blocks (one rewound, the other not).
 * `nameOf` gives the tasks a block is to/from/about, for the summary.
 */
export function chatterRuns(blocks: readonly Block[], nameOf: (b: Block, k: ChatterKind) => readonly string[], sameRun: (i: number, j: number) => boolean = () => true): Map<number, ChatterRun> {
  const runs = new Map<number, ChatterRun>();
  let cur: ChatterRun | null = null;
  const close = () => {
    if (cur && cur.end - cur.start + 1 >= CHATTER_RUN) runs.set(cur.start, cur);
    cur = null;
  };
  blocks.forEach((b, i) => {
    const k = chatterKind(b);
    if (!k) return close();
    if (cur && !sameRun(cur.end, i)) close();
    cur ??= { start: i, end: i, in: 0, out: 0, stopped: 0, names: [] };
    cur.end = i;
    cur[k]++;
    for (const n of nameOf(b, k)) if (n && !cur.names.includes(n)) cur.names.push(n);
  });
  close();
  return runs;
}

const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

/** `3 messages from / to agents · 2 subtasks stopped`. */
export function runSummary(r: ChatterRun): string {
  const parts: string[] = [];
  const msgs = r.in + r.out;
  if (msgs) {
    const dir = r.in && r.out ? 'between agents' : r.in ? 'from agents' : 'to agents';
    parts.push(`${plural(msgs, 'message', 'messages')} ${dir}`);
  }
  if (r.stopped) parts.push(plural(r.stopped, 'subtask stopped', 'subtasks stopped'));
  return parts.join(' · ');
}

/** The names, `a, b and 3 more`, for the summary's second half. */
export function runNames(names: readonly string[], max = 3): string {
  if (names.length <= max) return names.join(', ');
  return `${names.slice(0, max).join(', ')} and ${names.length - max} more`;
}

/**
 * The subtasks a `subtask_stopped` notice names (several when kept hints were joined), from
 * orochi's text: `[orochi: subtask "<title>" (task <id>) stopped: <status>…]`.
 * The title is Rust's `{:?}` of a string: quoted, with `\"` and `\\` escaped.
 */
export function stoppedSubtasks(text: string): { title: string; task_id: string; status: string }[] {
  const out: { title: string; task_id: string; status: string }[] = [];
  for (const m of text.matchAll(/subtask "((?:[^"\\]|\\.)*)" \(task ([0-9A-Za-z]+)\) stopped: ([^.(\]]+?)(?: \(|\.)/g)) {
    out.push({ title: m[1].replace(/\\(.)/g, '$1'), task_id: m[2], status: m[3].trim() });
  }
  return out;
}

/** The one line a `subtask_stopped` notice shows: `Subtask "a" stopped: done`, else orochi's generic label. */
export function stoppedLabel(text: string, fallback: string): string {
  const s = stoppedSubtasks(text);
  if (!s.length) return fallback;
  const each = s.map((x) => `“${x.title}”: ${x.status}`).join(', ');
  return `${s.length === 1 ? 'Subtask stopped' : `${s.length} subtasks stopped`} · ${each}`;
}

/** The first line of a message with light markdown dropped, for its one-line preview. */
export function firstLine(body: string): string {
  const line = body.trim().split('\n').find((l) => l.trim()) ?? '';
  return line
    .trim()
    .replace(/^(#+|[-*+]|\d+\.|>)\s+/, '')
    .replace(/\*\*|__|`/g, '');
}

/** Whether the one-line preview shows a message whole (one short line): nothing to expand. */
export const fitsOneLine = (body: string, chars = 140) => !body.trim().includes('\n') && body.trim().length <= chars;
