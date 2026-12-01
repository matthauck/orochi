// The subagent panel's model: the task's subagents as a tree (a subagent can start its own), and
// one subagent's own conversation, built from the transcript entries the daemon tags with
// `parent_tool_use_id` (its tool calls and results, and its text and thinking: docs/api.md).
import { parentOf, subKindOf } from './subwork';
import type { ToolResult, ToolUse } from './transcriptblocks';
import type { TranscriptEntry } from './types';

export interface SubagentRow {
  use: ToolUse;
  /** Nesting depth: 0 for one the main agent started. */
  depth: number;
}

/** Every subagent call (Task/Agent) of the transcript, depth first in start order. */
export function subagentRows(entries: readonly TranscriptEntry[]): SubagentRow[] {
  const kids = new Map<string | null, ToolUse[]>();
  const ids = new Set<string>();
  for (const e of entries) {
    if (e.type !== 'tool_use' || subKindOf(e.name, e.input) !== 'subagent') continue;
    ids.add(e.tool_use_id);
    const p = parentOf(e);
    const l = kids.get(p);
    if (l) l.push(e);
    else kids.set(p, [e]);
  }
  const out: SubagentRow[] = [];
  const walk = (p: string | null, depth: number) => {
    for (const use of kids.get(p) ?? []) {
      out.push({ use, depth });
      walk(use.tool_use_id, depth + 1);
    }
  };
  walk(null, 0);
  // A nested one whose parent call is not in the loaded entries: list it at the top level.
  for (const [p, l] of kids) if (p !== null && !ids.has(p)) for (const use of l) { out.push({ use, depth: 0 }); walk(use.tool_use_id, 1); }
  return out;
}

export type SubagentItem =
  | { kind: 'text'; seq: number; text: string; thinking: boolean }
  | { kind: 'tool'; seq: number; use: ToolUse; result: ToolResult | null };

/** What subagent `id` did, in order: its text and thinking, and its tool calls with their results. */
export function subagentTimeline(entries: readonly TranscriptEntry[], id: string): SubagentItem[] {
  const out: SubagentItem[] = [];
  const results = new Map<string, ToolResult>();
  for (const e of entries) if (e.type === 'tool_result' && parentOf(e) === id) results.set(e.tool_use_id, e);
  for (const e of entries) {
    if (parentOf(e) !== id) continue;
    if (e.type === 'subagent_text') out.push({ kind: 'text', seq: e.seq, text: e.text, thinking: !!e.thinking });
    else if (e.type === 'tool_use') out.push({ kind: 'tool', seq: e.seq, use: e, result: results.get(e.tool_use_id) ?? null });
  }
  return out;
}

/** The subagent to show when the panel opens without one picked: the latest running one, else the latest. */
export function defaultSubagent(rows: readonly SubagentRow[], running: (id: string) => boolean): string | null {
  for (let i = rows.length - 1; i >= 0; i--) if (running(rows[i].use.tool_use_id)) return rows[i].use.tool_use_id;
  return rows.at(-1)?.use.tool_use_id ?? null;
}
