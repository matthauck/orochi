// The transcript's drawing list: entries folded into blocks (a tool call with its result), with
// plumbing and held messages left out and the set_status chip moved to the end of its turn.
import { holdVerdicts, isOrochiToolLoad, isSetStatusTool } from './agentstatus';
import { parentOf, subKindOf, type SubKind } from './subwork';
import type { TranscriptEntry } from './types';

export type ToolUse = Extract<TranscriptEntry, { type: 'tool_use' }>;
export type ToolResult = Extract<TranscriptEntry, { type: 'tool_result' }>;
export type Block = { kind: 'entry'; e: TranscriptEntry } | { kind: 'tool'; use: ToolUse; result: ToolResult | null; sub: SubKind | null };

/** Tool results by `tool_use_id`. */
export function resultsById(entries: readonly TranscriptEntry[]): Map<string, ToolResult> {
  const m = new Map<string, ToolResult>();
  for (const e of entries) if (e.type === 'tool_result') m.set(e.tool_use_id, e);
  return m;
}

/** `running`: the task's turn is in progress (a trailing verdict stays hidden until it is over). */
export function buildBlocks(entries: readonly TranscriptEntry[], running: boolean, results = resultsById(entries)): Block[] {
  const out: Block[] = [];
  const used = new Set<string>();
  for (const e of entries) {
    if (parentOf(e)) continue; // a subagent's own call: drawn inside its Agent block
    if (e.type === 'user_message' && e.queued && !e.withdrawn) continue; // held: shown above the composer until delivered
    if (e.type === 'tool_use') {
      used.add(e.tool_use_id);
      if (isOrochiToolLoad(e.name, e.input)) continue; // loading set_status: plumbing
      out.push({ kind: 'tool', use: e, result: results.get(e.tool_use_id) ?? null, sub: subKindOf(e.name, e.input) });
    } else if (e.type === 'tool_result') {
      if (!used.has(e.tool_use_id)) out.push({ kind: 'entry', e }); // orphan result
    } else out.push({ kind: 'entry', e });
  }
  // The set_status chip goes at the end of its turn, and only once that turn is over.
  return holdVerdicts(
    out,
    (b) => (b.kind === 'tool' && isSetStatusTool(b.use.name) ? 'verdict' : b.kind === 'entry' && b.e.type === 'user_message' ? 'user' : 'other'),
    running,
  );
}
