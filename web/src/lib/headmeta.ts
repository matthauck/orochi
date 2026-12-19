// Pure helpers for the quiet meta lines of the task and PR page headers.

import { staleVerdict, taskSignal, type Tone } from './rowsignal';
import type { TaskView } from './types';

export interface HeadStatus {
  /** Short label, sentence case: "Waiting on review". */
  label: string;
  /** Dot colour: a signal tone, or `mine` (the "needs you" accent) when it is your turn and nothing louder applies. */
  dot: Tone | 'mine';
  live: boolean;
  /** The agent's own explanation ("client changes in PR #481; CI all green"), shown on its own dim line. */
  detail: string | null;
}

const cap = (s: string) => (s ? s[0].toUpperCase() + s.slice(1) : s);

/** Status dot + short label + detail of a task. The dot, not a "Your turn" pill, says whose turn it is. */
export function taskHeadStatus(t: TaskView, questions = 0): HeadStatus | null {
  const s = taskSignal(t, questions);
  if (!s) return null;
  const open = !t.done_at && !t.archived_at && !t.starting;
  const quiet = s.tone === 'dim' || s.tone === 'info' || s.tone === 'ok';
  const dot: Tone | 'mine' = open && t.turn === 'me' && quiet ? 'mine' : s.tone;
  const detail = open && t.agent_status && t.agent_state !== 'running' && !staleVerdict(t) ? t.agent_status_reason?.trim() || null : null;
  return { label: cap(s.text), dot, live: !!s.live, detail };
}

/** "+30 −5 in 4 files" (null when the PR has no line changes yet). */
export function prStatLine(d: { additions?: number; deletions?: number; changed_files?: number } | null | undefined): string | null {
  if (!d || (!d.additions && !d.deletions)) return null;
  const n = d.changed_files ?? 0;
  return `+${d.additions ?? 0} −${d.deletions ?? 0} in ${n} file${n === 1 ? '' : 's'}`;
}

/** The session the PR page's `right` arrow opens: the unfinished work session, else the newest work session. */
export function workSessionOf(sessions: TaskView[]): TaskView | null {
  return sessions.find((t) => t.kind === 'work') ?? null;
}

