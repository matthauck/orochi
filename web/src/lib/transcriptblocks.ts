// The transcript's drawing list: entries folded into blocks (a tool call with its result), with
// held messages left out. Everything else is drawn where it is: the daemon already keeps the
// status line out of replies and adds the turn's status as an entry at its end.
import { blockSubKind, parentOf, type SubKind } from './subwork';
import type { SubWorkActivity, TranscriptEntry } from './types';

export type ToolUse = Extract<TranscriptEntry, { type: 'tool_use' }>;
export type ToolResult = Extract<TranscriptEntry, { type: 'tool_result' }>;
export type Block = { kind: 'entry'; e: TranscriptEntry } | { kind: 'tool'; use: ToolUse; result: ToolResult | null; sub: SubKind | null };

/** Tool results by `tool_use_id`. */
export function resultsById(entries: readonly TranscriptEntry[]): Map<string, ToolResult> {
  const m = new Map<string, ToolResult>();
  for (const e of entries) if (e.type === 'tool_result') m.set(e.tool_use_id, e);
  return m;
}

/** `activity`: the task's sub-work, so a foreground Bash moved to the background is drawn as the background job it became. */
export function buildBlocks(entries: readonly TranscriptEntry[], results = resultsById(entries), activity?: SubWorkActivity | null): Block[] {
  const out: Block[] = [];
  const used = new Set<string>();
  for (const e of entries) {
    if (parentOf(e)) continue; // a subagent's own call: drawn inside its Agent block
    if (e.type === 'user_message' && e.queued && !e.withdrawn) continue; // held: shown above the composer until delivered
    if (e.type === 'tool_use') {
      used.add(e.tool_use_id);
      const result = results.get(e.tool_use_id) ?? null;
      out.push({ kind: 'tool', use: e, result, sub: blockSubKind(e, result, activity) });
    } else if (e.type === 'tool_result') {
      if (!used.has(e.tool_use_id)) out.push({ kind: 'entry', e }); // orphan result
    } else out.push({ kind: 'entry', e });
  }
  return out;
}
