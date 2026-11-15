// Pure helpers that make file-editing tool calls readable: a small diff for Edit / MultiEdit / Write
// inputs instead of their JSON, and a digest of what a subagent's calls did.

import type { TranscriptEntry } from './types';

type ToolUse = Extract<TranscriptEntry, { type: 'tool_use' }>;
type ToolResult = Extract<TranscriptEntry, { type: 'tool_result' }>;

export interface EditHunk {
  del: string[];
  add: string[];
}

export interface EditPreview {
  file: string;
  /** `edit` (replace), `write` (whole file). */
  kind: 'edit' | 'write';
  hunks: EditHunk[];
  added: number;
  removed: number;
}

/** Lines of the hunk body; a trailing newline does not make an empty last line. */
const lines = (s: string): string[] => (s === '' ? [] : s.replace(/\n$/, '').split('\n'));

const FILE_TOOLS = new Set(['Edit', 'MultiEdit', 'Write', 'NotebookEdit']);

/** Whether the call changes a file (Edit, MultiEdit, Write, NotebookEdit). */
export const isFileEdit = (name: string): boolean => FILE_TOOLS.has(name);

/** The diff a file-editing call makes, or null for any other call (or an input of an unexpected shape). */
export function editPreview(name: string, input: unknown): EditPreview | null {
  if (!input || typeof input !== 'object') return null;
  const o = input as Record<string, unknown>;
  const file = typeof o.file_path === 'string' ? o.file_path : typeof o.notebook_path === 'string' ? o.notebook_path : null;
  if (!file) return null;
  const pair = (a: unknown, b: unknown): EditHunk | null =>
    typeof a === 'string' && typeof b === 'string' ? { del: lines(a), add: lines(b) } : null;
  let hunks: EditHunk[] = [];
  let kind: EditPreview['kind'] = 'edit';
  if (name === 'Edit') {
    const h = pair(o.old_string, o.new_string);
    if (!h) return null;
    hunks = [h];
  } else if (name === 'MultiEdit') {
    if (!Array.isArray(o.edits)) return null;
    hunks = o.edits.map((e) => (e && typeof e === 'object' ? pair((e as Record<string, unknown>).old_string, (e as Record<string, unknown>).new_string) : null)).filter((h): h is EditHunk => h !== null);
  } else if (name === 'Write') {
    if (typeof o.content !== 'string') return null;
    kind = 'write';
    hunks = [{ del: [], add: lines(o.content) }];
  } else if (name === 'NotebookEdit') {
    if (typeof o.new_source !== 'string') return null;
    hunks = [{ del: [], add: lines(o.new_source) }];
  } else {
    return null;
  }
  const added = hunks.reduce((n, h) => n + h.add.length, 0);
  const removed = hunks.reduce((n, h) => n + h.del.length, 0);
  return { file, kind, hunks, added, removed };
}

/** `src/lib/foo.ts` from `/Users/me/code/x/wt/01/src/lib/foo.ts`: the path inside the common root of `all`. */
export function shortPath(path: string, all: readonly string[]): string {
  const split = (p: string) => p.split('/');
  const parts = all.map(split);
  let common = 0;
  if (parts.length > 1) {
    const first = parts[0];
    outer: for (; common < first.length - 1; common++) {
      for (const p of parts) if (p.length - 1 <= common || p[common] !== first[common]) break outer;
    }
  }
  const mine = split(path);
  // One file alone (or no shared root): its last three segments.
  const rest = common > 0 ? mine.slice(common) : mine.slice(-3);
  return rest.join('/');
}

export interface FileTouch {
  path: string;
  short: string;
  /** Calls that changed it. */
  edits: number;
  added: number;
  removed: number;
  /** A call on it failed. */
  failed: boolean;
}

export interface SubDigest {
  files: FileTouch[];
  /** `["3 reads", "2 searches", "4 commands"]`: the calls that changed nothing, grouped. */
  other: string[];
}

const GROUPS: [RegExp, string, string][] = [
  [/^(Read|NotebookRead)$/, 'read', 'reads'],
  [/^(Grep|Glob|LS|ToolSearch)$/, 'search', 'searches'],
  [/^Bash$/, 'command', 'commands'],
  [/^(WebFetch|WebSearch)$/, 'web call', 'web calls'],
];

/** What a subagent's calls did: the files it changed (in first-touched order) and a count of the rest. */
export function subDigest(kids: readonly ToolUse[], results: ReadonlyMap<string, ToolResult>): SubDigest {
  const byPath = new Map<string, FileTouch>();
  const counts = new Map<string, number>();
  for (const k of kids) {
    const p = editPreview(k.name, k.input);
    if (p) {
      const r = results.get(k.tool_use_id);
      const t = byPath.get(p.file) ?? { path: p.file, short: '', edits: 0, added: 0, removed: 0, failed: false };
      t.edits++;
      if (r && !r.ok) t.failed = true;
      else {
        t.added += p.added;
        t.removed += p.removed;
      }
      byPath.set(p.file, t);
      continue;
    }
    const g = GROUPS.find(([re]) => re.test(k.name));
    const key = g ? g[1] : 'other call';
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  const paths = [...byPath.keys()];
  const files = [...byPath.values()].map((t) => ({ ...t, short: shortPath(t.path, paths) }));
  const plural = (k: string, n: number) => {
    const g = GROUPS.find(([, one]) => one === k);
    return `${n} ${n === 1 ? k : g ? g[2] : `${k}s`}`;
  };
  const order = [...GROUPS.map(([, one]) => one), 'other call'];
  const other = order.filter((k) => counts.has(k)).map((k) => plural(k, counts.get(k)!));
  return { files, other };
}

/** How many of a subagent's calls show before "Show earlier calls". */
export const KIDS_SHOWN = 6;

/** The calls shown: all when expanded, else the last [`KIDS_SHOWN`]. */
export function visibleKids<T>(kids: readonly T[], showAll: boolean): { shown: readonly T[]; hidden: number } {
  if (showAll || kids.length <= KIDS_SHOWN) return { shown: kids, hidden: 0 };
  return { shown: kids.slice(-KIDS_SHOWN), hidden: kids.length - KIDS_SHOWN };
}
