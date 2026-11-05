// Pure logic for the transcript's live "Thinking…" / "Running <tool>…" indicator and thinking labels.

import type { AgentState, TranscriptEntry } from './types';

export type Activity =
  | { kind: 'none' }
  | { kind: 'thinking'; since: string | null }
  | { kind: 'tool'; name: string; since: string };

const NONE: Activity = { kind: 'none' };

/**
 * What the agent is visibly doing right now, or `none` when no indicator should show.
 *
 * Shown only while the agent is `running`. Suppressed while visible assistant text is streaming (the
 * text's own cursor is the signal) and while a permission prompt waits on the user. A tool call in flight
 * (a `tool_use` without a `tool_result` since the last real user message) yields `tool`; anything else
 * (before the first output, in the middle of extended thinking, between tool calls) yields `thinking`.
 * `since` is when the current wait began (timestamp of the last entry), for the elapsed counter.
 */
export function activityOf(state: AgentState | null | undefined, entries: readonly TranscriptEntry[]): Activity {
  if (state !== 'running') return NONE;
  let last: TranscriptEntry | undefined;
  for (let i = entries.length - 1; i >= 0; i--) {
    if (entries[i].type !== 'system') {
      last = entries[i];
      break;
    }
  }
  if (!last) return { kind: 'thinking', since: null };
  if (last.type === 'assistant_text' && last.partial) return NONE;
  if (last.type === 'permission_prompt' && last.decision === null) return NONE;

  // Window = entries since the last non-queued user message (a queued steer does not start a new turn).
  let start = 0;
  for (let i = entries.length - 1; i >= 0; i--) {
    const e = entries[i];
    if (e.type === 'user_message' && !e.queued) {
      start = i;
      break;
    }
  }
  const done = new Set<string>();
  for (let i = start; i < entries.length; i++) {
    const e = entries[i];
    if (e.type === 'tool_result') done.add(e.tool_use_id);
  }
  for (let i = entries.length - 1; i >= start; i--) {
    const e = entries[i];
    if (e.type === 'tool_use' && !done.has(e.tool_use_id)) return { kind: 'tool', name: e.name, since: e.ts };
  }
  return { kind: 'thinking', since: last.ts };
}

/** Whole seconds elapsed since `since` (never negative); `null` when unknown. */
export function elapsedSeconds(since: string | null, now = Date.now()): number | null {
  if (!since) return null;
  const t = Date.parse(since);
  if (Number.isNaN(t)) return null;
  return Math.max(0, Math.floor((now - t) / 1000));
}

/** `7s`, `1m 05s`. */
export function formatSeconds(s: number): string {
  if (s < 60) return `${s}s`;
  return `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, '0')}s`;
}

/** Indicator label, e.g. `Thinking… 4s` or `Running Bash… 12s`. */
export function activityLabel(a: Activity, now = Date.now()): string {
  if (a.kind === 'none') return '';
  const base = a.kind === 'tool' ? `Running ${a.name}…` : 'Thinking…';
  const s = elapsedSeconds(a.since, now);
  return s === null ? base : `${base} ${formatSeconds(s)}`;
}

/** Collapsed header for a thinking entry: `Thinking`, `Thought for 12s`, `Thought briefly`. */
export function thoughtLabel(e: { partial: boolean; duration_ms?: number | null }): string {
  if (e.partial) return 'Thinking';
  if (e.duration_ms == null) return 'Thought';
  const s = Math.round(e.duration_ms / 1000);
  return s < 1 ? 'Thought briefly' : `Thought for ${formatSeconds(s)}`;
}
