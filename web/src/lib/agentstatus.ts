// The agent's end-of-turn verdict: the `mcp__orochi__set_status` tool (preferred) or, as a fallback,
// a trailing `orochi-status:` line that the daemon strips from the final text.
import type { AgentStatus } from './types';

export const isSetStatusTool = (name: string) => name === 'mcp__orochi__set_status' || name === 'set_status';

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
