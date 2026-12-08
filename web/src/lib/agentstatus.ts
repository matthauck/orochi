// The agent's end-of-turn status. The daemon takes it from the final reply's `orochi-status:`
// line (the line never reaches clients) and adds it as an `agent_status` entry at the end of the
// turn. Sessions from before that reported it with the `mcp__orochi__set_status` tool instead;
// those calls are drawn the same way, where they were made.
import type { AgentStatus } from './types';

export const isSetStatusTool = (name: string) => name === 'mcp__orochi__set_status' || name === 'set_status';

const LABEL: Record<AgentStatus, string> = { needs_input: 'Waiting for you', done: 'Ready for review', blocked: 'Blocked', waiting: 'Waiting', idle: 'Idle' };

export type StatusChip = { status: string; label: string; reason: string };

/** The chip for a status and reason; unknown status values pass through as text. */
export function statusChip(status: unknown, reason: unknown): StatusChip {
  const s = typeof status === 'string' ? status : '';
  return { status: s, label: LABEL[s as AgentStatus] ?? s, reason: typeof reason === 'string' ? reason : '' };
}

/** The chip of a `set_status` call (its `{status, reason}` input). */
export function statusCall(input: unknown): StatusChip {
  const o = (input && typeof input === 'object' ? input : {}) as Record<string, unknown>;
  return statusChip(o.status, o.reason);
}
