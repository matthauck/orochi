// The agent's end-of-turn verdict: the `mcp__orochi__set_status` tool (preferred) or, as a fallback,
// a trailing `orochi-status:` line that the daemon strips from the final text.
import type { AgentStatus } from './types';

export const isSetStatusTool = (name: string) => name === 'mcp__orochi__set_status' || name === 'set_status';

/** True while a turn is in progress (the agent is working or waiting on a permission). */
export const inTurn = (state: string | null | undefined) => state === 'running' || state === 'waiting_permission';

/**
 * The agent calls set_status before its final reply (it is a tool call), but the verdict reads as
 * the turn's last word: hold each one until its turn ends (the next user message, or the end of
 * the list once the turn is over) and place it there. While the turn runs, a trailing verdict is
 * hidden rather than drawn above text that is still streaming in.
 */
export function holdVerdicts<T>(items: T[], kind: (t: T) => 'verdict' | 'user' | 'other', running: boolean): T[] {
  const out: T[] = [];
  let held: T | null = null;
  const flush = () => {
    if (held !== null) out.push(held);
    held = null;
  };
  for (const it of items) {
    const k = kind(it);
    if (k === 'verdict') {
      flush();
      held = it;
      continue;
    }
    if (k === 'user') flush();
    out.push(it);
  }
  if (!running) flush();
  return out;
}

/**
 * A `ToolSearch` call that only loads orochi's own MCP tools (Claude Code defers MCP tools, so the
 * agent loads `set_status` before calling it). Plumbing: the transcript hides it.
 */
export function isOrochiToolLoad(name: string, input: unknown): boolean {
  if (name !== 'ToolSearch') return false;
  const q = (input && typeof input === 'object' ? (input as Record<string, unknown>).query : null);
  if (typeof q !== 'string' || !q.startsWith('select:')) return false;
  const names = q.slice('select:'.length).split(',').map((n) => n.trim());
  return names.length > 0 && names.every((n) => /^mcp__orochi__\w+$/.test(n));
}

const LABEL: Record<AgentStatus, string> = { needs_input: 'Waiting for you', done: 'Ready for review', blocked: 'Blocked', waiting: 'Waiting' };

/** `{status, reason}` of a set_status call; unknown status values pass through as text. */
export function statusCall(input: unknown): { status: string; label: string; reason: string } {
  const o = (input && typeof input === 'object' ? input : {}) as Record<string, unknown>;
  const status = typeof o.status === 'string' ? o.status : '';
  return { status, label: LABEL[status as AgentStatus] ?? status, reason: typeof o.reason === 'string' ? o.reason : '' };
}

const MARK = 'orochi-status:';
/**
 * While an assistant text streams, hide a last line that is (the start of) the `orochi-status:`
 * line so it does not flash before the daemon strips it. Final texts come back already stripped.
 */
export function hideStreamingStatus(text: string): string {
  const i = text.lastIndexOf('\n');
  const last = text.slice(i + 1).trim().replace(/^`/, '');
  if (!last) return text;
  const isStatus = last.startsWith(MARK) || (last.length >= 2 && MARK.startsWith(last));
  return isStatus ? text.slice(0, Math.max(0, i)).trimEnd() : text;
}
