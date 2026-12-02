// A task's subagents: their tree for the task list (a subagent can start its own), and one
// subagent's own conversation for the pane, built from the transcript entries the daemon tags with
// `parent_tool_use_id` (its tool calls and results, and its text and thinking: docs/api.md).
import { parentOf, subKindOf } from './subwork';
import type { ToolResult, ToolUse } from './transcriptblocks';
import type { SubWork, SubWorkActivity, TranscriptEntry } from './types';

/** The Agent/Task call `id` of the transcript, if it is one. */
export function subagentUse(entries: readonly TranscriptEntry[], id: string): ToolUse | null {
  for (const e of entries) if (e.type === 'tool_use' && e.tool_use_id === id && subKindOf(e.name, e.input) === 'subagent') return e;
  return null;
}

/** What a subagent was asked: its description (else its type, else the tool name). */
export function subagentTitle(u: { name: string; input: unknown }): string {
  const i = (u.input ?? {}) as Record<string, unknown>;
  return (typeof i.description === 'string' && i.description.trim()) || (typeof i.subagent_type === 'string' && i.subagent_type) || u.name;
}

/**
 * Subagent `id`'s own conversation as a transcript the task's transcript view can show: its prompt as
 * the opening user message, its text and thinking as replies, its tool calls as top-level calls. What
 * the subagents *it* started did keeps their parent tags, so it nests under their calls as usual.
 * A foreground subagent's report also comes back as its call's result: that is the closing reply
 * only when no text of its own was recorded (tasks from before orochi kept it).
 */
export function subagentEntries(entries: readonly TranscriptEntry[], id: string): TranscriptEntry[] {
  const call = subagentUse(entries, id);
  if (!call) return [];
  const input = (call.input ?? {}) as Record<string, unknown>;
  const out: TranscriptEntry[] = [];
  const prompt = typeof input.prompt === 'string' ? input.prompt : '';
  if (prompt) out.push({ seq: call.seq, task_id: call.task_id, session_id: call.session_id, ts: call.ts, type: 'user_message', text: prompt, queued: false });
  // Subagents started (directly or not) by this one: their entries pass through untouched.
  const below = new Set<string>();
  let spoke = false;
  let report: ToolResult | null = null;
  for (const e of entries) {
    if (e.type === 'tool_result' && e.tool_use_id === id && !parentOf(e)) report = e;
    const p = parentOf(e);
    if (p === null) continue;
    if (p === id) {
      if (e.type === 'subagent_text') {
        const { parent_tool_use_id: _p, thinking, text, type: _t, ...b } = e;
        if (thinking) out.push({ ...b, type: 'thinking', text, partial: false });
        else {
          spoke = true;
          out.push({ ...b, type: 'assistant_text', message_id: `sub-${e.seq}`, text, partial: false });
        }
      } else if (e.type === 'tool_use' || e.type === 'tool_result') {
        out.push({ ...e, parent_tool_use_id: null });
      }
      if (e.type === 'tool_use' && subKindOf(e.name, e.input) === 'subagent') below.add(e.tool_use_id);
    } else if (below.has(p)) {
      out.push(e);
      if (e.type === 'tool_use' && subKindOf(e.name, e.input) === 'subagent') below.add(e.tool_use_id);
    }
  }
  if (report && !spoke && input.run_in_background !== true && report.summary.trim()) {
    out.push({ seq: report.seq, task_id: report.task_id, session_id: report.session_id, ts: report.ts, type: 'assistant_text', message_id: `sub-${report.seq}`, text: report.summary, partial: false });
  }
  return out;
}

export interface TreeRow {
  w: SubWork;
  depth: number;
}

/**
 * A task's subagents for the list: the daemon's `activity` ones (running, and the last few finished),
 * nested under the subagent that started them when the transcript is loaded and says so, else flat;
 * in start order. One whose parent is not among them shows at the top level.
 */
export function subagentTree(activity: SubWorkActivity | null | undefined, entries?: readonly TranscriptEntry[]): TreeRow[] {
  const ws = [...(activity?.subagents ?? [])].sort((a, b) => (a.started_at < b.started_at ? -1 : a.started_at > b.started_at ? 1 : 0));
  const ids = new Set(ws.map((w) => w.id));
  const parent = new Map<string, string>();
  for (const e of entries ?? []) {
    if (e.type !== 'tool_use' || !ids.has(e.tool_use_id)) continue;
    const p = parentOf(e);
    if (p && ids.has(p)) parent.set(e.tool_use_id, p);
  }
  const kids = new Map<string | null, SubWork[]>();
  for (const w of ws) {
    const p = parent.get(w.id) ?? null;
    const l = kids.get(p);
    if (l) l.push(w);
    else kids.set(p, [w]);
  }
  const out: TreeRow[] = [];
  const walk = (p: string | null, depth: number) => {
    for (const w of kids.get(p) ?? []) {
      out.push({ w, depth });
      walk(w.id, depth + 1);
    }
  };
  walk(null, 0);
  return out;
}
