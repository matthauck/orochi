// Whether the agent switched itself into plan mode: a successful EnterPlanMode call with no
// approved ExitPlanMode after it (a declined plan keeps it planning). The session's configured
// permission mode does not change, so the task header shows this separately. A new session
// starts in the configured mode again, so only calls of the latest session count.

import type { TranscriptEntry } from './types';

export const ENTER_PLAN = 'EnterPlanMode';
export const EXIT_PLAN = 'ExitPlanMode';

export function inPlanMode(entries: readonly TranscriptEntry[] | undefined): boolean {
  if (!entries?.length) return false;
  const ok = new Map<string, boolean>();
  for (const e of entries) if (e.type === 'tool_result' && !e.parent_tool_use_id) ok.set(e.tool_use_id, e.ok);
  let planning = false;
  let session: string | null | undefined;
  for (const e of entries) {
    if (e.session_id && e.session_id !== session) {
      if (session !== undefined) planning = false;
      session = e.session_id;
    }
    if (e.type !== 'tool_use' || e.parent_tool_use_id) continue;
    if (e.name !== ENTER_PLAN && e.name !== EXIT_PLAN) continue;
    if (ok.get(e.tool_use_id) !== true) continue; // pending, denied or failed: no switch
    planning = e.name === ENTER_PLAN;
  }
  return planning;
}
