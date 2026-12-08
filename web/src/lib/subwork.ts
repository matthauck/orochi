// Pure logic for subagents / background tasks: classify tool calls, resolve their status, label them.

import { formatSeconds } from './activity';
import type { SubWork, SubWorkActivity, SubWorkStatus, TranscriptEntry } from './types';

type ToolUse = Extract<TranscriptEntry, { type: 'tool_use' }>;
type ToolResult = Extract<TranscriptEntry, { type: 'tool_result' }>;

export const isSubagentTool = (name: string): boolean => name === 'Task' || name === 'Agent';

export function isBackgroundBash(name: string, input: unknown): boolean {
  return name === 'Bash' && !!input && typeof input === 'object' && (input as { run_in_background?: unknown }).run_in_background === true;
}

export type SubKind = 'subagent' | 'background';

/** Which kind of sub-work a tool call starts, if any. */
export function subKindOf(name: string, input: unknown): SubKind | null {
  if (isSubagentTool(name)) return 'subagent';
  if (isBackgroundBash(name, input)) return 'background';
  return null;
}

/**
 * The result of a foreground Bash call that was moved to the background (Ctrl+B / `POST .../background`, or
 * claude's own Bash timeout): an ack, not the command's output. The daemon's `activity` tracks it from then on.
 */
export function isMovedToBackground(r: Pick<ToolResult, 'summary'> | null | undefined): boolean {
  return !!r && (/^Command was manually backgrounded\b/.test(r.summary) || /^Command did not complete within its .* and was moved to the background/.test(r.summary));
}

/** Like `subKindOf`, also counting a foreground Bash the daemon reports as a background job now (it was moved there). */
export function blockSubKind(use: Pick<ToolUse, 'name' | 'input' | 'tool_use_id'>, result: ToolResult | null, a: SubWorkActivity | null | undefined): SubKind | null {
  const k = subKindOf(use.name, use.input);
  if (k || use.name !== 'Bash') return k;
  return a?.background.some((w) => w.id === use.tool_use_id) || isMovedToBackground(result) ? 'background' : null;
}

/**
 * Top-level calls of a running turn that can still be moved to the background (`POST /api/tasks/:id/background`):
 * a Bash command or a subagent that runs in the foreground and has no result yet, newest last. The daemon has the
 * final say (one still waiting for permission is not running yet: 404).
 */
export function foregroundCalls(entries: readonly TranscriptEntry[], a: SubWorkActivity | null | undefined): string[] {
  const done = new Set<string>();
  for (const e of entries) if (e.type === 'tool_result' && !e.parent_tool_use_id) done.add(e.tool_use_id);
  const bg = new Set(allSubWork(a).filter((w) => w.backgrounded).map((w) => w.id));
  const out: string[] = [];
  for (const e of entries) {
    if (e.type !== 'tool_use' || e.parent_tool_use_id || done.has(e.tool_use_id) || bg.has(e.tool_use_id)) continue;
    const input = e.input as { run_in_background?: unknown } | null;
    if (input && typeof input === 'object' && input.run_in_background === true) continue;
    if (e.name === 'Bash' || isSubagentTool(e.name)) out.push(e.tool_use_id);
  }
  return out;
}

/** Nested (subagent-made) entries carry the parent Task/Agent call's id. */
export function parentOf(e: TranscriptEntry): string | null {
  if (e.type === 'subagent_text') return e.parent_tool_use_id;
  return (e.type === 'tool_use' || e.type === 'tool_result') && e.parent_tool_use_id ? e.parent_tool_use_id : null;
}

export function allSubWork(a: SubWorkActivity | null | undefined): SubWork[] {
  return a ? [...a.subagents, ...a.background] : [];
}

/** The synthetic result the daemon appends for a call whose turn was interrupted (docs/api.md, Transcript). */
export function isInterruptedResult(r: Pick<ToolResult, 'ok' | 'summary'> | null | undefined): boolean {
  return !!r && !r.ok && r.summary === 'interrupted';
}

/** Running backgrounded entries (what "Stop background jobs" stops). */
export function runningBackgroundWork(a: SubWorkActivity | null | undefined): SubWork[] {
  return allSubWork(a).filter((w) => w.status === 'running' && w.backgrounded);
}

export function runningSubWork(a: SubWorkActivity | null | undefined): SubWork[] {
  return allSubWork(a).filter((w) => w.status === 'running');
}

/** `2 subagents · 1 background`, or null when nothing is running. */
export function subworkSummary(a: SubWorkActivity | null | undefined): string | null {
  if (!a) return null;
  const s = a.subagents.filter((w) => w.status === 'running').length;
  const b = a.background.filter((w) => w.status === 'running').length;
  const parts: string[] = [];
  if (s) parts.push(`${s} subagent${s === 1 ? '' : 's'}`);
  if (b) parts.push(`${b} background`);
  return parts.length ? parts.join(' · ') : null;
}

/** Compact form for list rows: `2 agents · 1 bg`. */
export function subworkShort(a: SubWorkActivity | null | undefined): string | null {
  const full = subworkSummary(a);
  return full ? full.replace(/ subagents?/, (m) => (m.trim() === 'subagent' ? ' agent' : ' agents')).replace(' background', ' bg') : null;
}

export interface SubState {
  status: SubWorkStatus;
  startedAt: string;
  endedAt: string | null;
  toolUses: number | null;
  currentTool: string | null;
}

/**
 * Status of a Task/Agent or background-Bash call. The daemon's `activity` is authoritative while it
 * knows the id (a background launch's own tool_result is only an ack). Otherwise the tool result decides
 * (ok = done), and a call without a result is running.
 */
export function subState(use: ToolUse, result: ToolResult | null, a: SubWorkActivity | null | undefined): SubState {
  const w = allSubWork(a).find((x) => x.id === use.tool_use_id);
  if (w) return { status: w.status, startedAt: w.started_at, endedAt: w.ended_at ?? null, toolUses: w.tool_uses, currentTool: w.current_tool ?? null };
  if (isInterruptedResult(result)) return { status: 'stopped', startedAt: use.ts, endedAt: result!.ts, toolUses: null, currentTool: null };
  if (result) return { status: result.ok ? 'done' : 'failed', startedAt: use.ts, endedAt: result.ts, toolUses: null, currentTool: null };
  return { status: 'running', startedAt: use.ts, endedAt: null, toolUses: null, currentTool: null };
}

function secondsBetween(a: string, b: number): number | null {
  const t = Date.parse(a);
  return Number.isNaN(t) ? null : Math.max(0, Math.floor((b - t) / 1000));
}

/** `running 42s`, `done in 1m 03s`, `failed after 5s`, `stopped after 8s`. */
export function subStatusText(s: SubState, now = Date.now()): string {
  const end = s.endedAt ? Date.parse(s.endedAt) : now;
  const secs = secondsBetween(s.startedAt, Number.isNaN(end) ? now : end);
  const d = secs === null ? '' : formatSeconds(secs);
  switch (s.status) {
    case 'running': return d ? `running ${d}` : 'running';
    case 'done': return d ? `done in ${d}` : 'done';
    case 'failed': return d ? `failed after ${d}` : 'failed';
    case 'stopped': return d ? `stopped after ${d}` : 'stopped';
  }
}

/** Longest command or description a block title shows; the block's body has the whole thing. */
export const SUB_TITLE_MAX = 120;

/**
 * Block title: `Subagent: read the file` / `Running in background: sleep 20`. Whitespace (a heredoc prompt's
 * newlines) collapses to one space and the text is cut at `SUB_TITLE_MAX` characters, so a long command such as
 * a review prompt handed to another agent's CLI stays one line.
 */
export function subTitle(kind: SubKind, name: string, input: unknown): string {
  const o = (input && typeof input === 'object' ? input : {}) as Record<string, unknown>;
  const str = (k: string) => (typeof o[k] === 'string' ? (o[k] as string) : '');
  if (kind === 'subagent') return `Subagent: ${clip(str('description') || str('subagent_type') || name)}`;
  return `Running in background: ${clip(str('command') || str('description') || name)}`;
}

function clip(s: string): string {
  const one = s.replace(/\s+/g, ' ').trim();
  return one.length > SUB_TITLE_MAX ? `${one.slice(0, SUB_TITLE_MAX - 1).trimEnd()}…` : one;
}

/** Subagents' own calls by parent id, in order. */
export function nestedByParent(entries: readonly TranscriptEntry[]): Map<string, ToolUse[]> {
  const m = new Map<string, ToolUse[]>();
  for (const e of entries) {
    if (e.type === 'tool_use' && e.parent_tool_use_id) {
      const l = m.get(e.parent_tool_use_id);
      if (l) l.push(e);
      else m.set(e.parent_tool_use_id, [e]);
    }
  }
  return m;
}
