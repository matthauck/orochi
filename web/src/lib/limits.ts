// Pure helpers for the subscription-limit gauge (UsageResponse.limits, docs/api.md).

import type { LimitWindow, PlanLimits, UsageResponse } from './types';
import { ERR_PCT, WARN_PCT, formatCost, type ContextLevel } from './usage';

export interface WindowView {
  /** 0..100, whole percent. A window that has already reset reads 0. */
  pct: number;
  level: ContextLevel;
  /** The window rolled over since claude last reported it. */
  reset: boolean;
  resetsAt: number;
}

/** What one window shows at `nowMs`: past its reset time it is empty until the next report. */
export function windowView(w: LimitWindow | null | undefined, nowMs: number): WindowView | null {
  if (!w) return null;
  const resetsAt = Date.parse(w.resets_at);
  const reset = Number.isFinite(resetsAt) && resetsAt <= nowMs;
  const pct = reset ? 0 : Math.max(0, Math.min(100, Math.round(w.utilization * 100)));
  const level: ContextLevel = pct > ERR_PCT ? 'err' : pct > WARN_PCT ? 'warn' : 'ok';
  return { pct, level, reset, resetsAt };
}

/** "2h 05m", "45m", "3d 4h", "<1m"; "now" once past. */
export function formatUntil(targetMs: number, nowMs: number): string {
  const mins = Math.floor((targetMs - nowMs) / 60_000);
  if (!(targetMs - nowMs > 0)) return 'now';
  if (mins < 1) return '<1m';
  const d = Math.floor(mins / 1440);
  const h = Math.floor((mins % 1440) / 60);
  const m = mins % 60;
  if (d > 0) return `${d}d ${h}h`;
  if (h > 0) return `${h}h ${String(m).padStart(2, '0')}m`;
  return `${m}m`;
}

/**
 * Work is running on paid extra-usage (overage) credits: claude last said so and no reported window has rolled over
 * since (a reset brings the plan's own allowance back).
 */
export function usingCredits(l: PlanLimits | null | undefined, nowMs: number): boolean {
  if (!l?.using_overage) return false;
  return ![l.five_hour, l.seven_day].some((w) => windowView(w, nowMs)?.reset);
}

export const CREDITS_NOTE = 'Plan limit reached: using extra-usage credits';

function line(label: string, w: LimitWindow | null | undefined, nowMs: number): string | null {
  const v = windowView(w, nowMs);
  if (!v) return null;
  if (v.reset) return `${label}: reset`;
  return `${label}: ${v.pct}% used, resets in ${formatUntil(v.resetsAt, nowMs)}`;
}

/** UTC date `YYYY-MM-DD`, the key of `UsageResponse.days`. */
function utcDay(nowMs: number): string {
  return new Date(nowMs).toISOString().slice(0, 10);
}

/** API-equivalent cost of the task on screen (when it has spent any) and of today (UTC). */
function costNote(u: UsageResponse, nowMs: number, taskCost: number | undefined): string {
  const today = `${formatCost(u.days.find((d) => d.date === utcDay(nowMs))?.cost_usd ?? 0)} today`;
  return `API-equivalent cost: ${taskCost ? `${formatCost(taskCost)} this task, ` : ''}${today}`;
}

/** Multi-line hover text: both windows, then the API-equivalent cost (this task, today). */
export function limitsTitle(u: UsageResponse | null, nowMs: number, taskCost?: number): string {
  const l: PlanLimits | undefined = u?.limits;
  const lines = [line('5-hour window', l?.five_hour, nowMs), line('Weekly window', l?.seven_day, nowMs)].filter(
    (s): s is string => s != null,
  );
  if (usingCredits(l, nowMs)) lines.push(CREDITS_NOTE);
  if (u) lines.push(costNote(u, nowMs, taskCost));
  return lines.join('\n');
}

export interface LimitRow {
  label: string;
  view: WindowView;
  /** `resets in 2h 05m`, or `reset` once it rolled over. */
  when: string;
  /** Wall-clock reset time, `3:00 PM` (with the weekday when it is not today). */
  at: string;
}

/** What the gauge's click-open panel lists: one row per reported window, then the notes. */
export function limitsDetail(
  u: UsageResponse | null,
  nowMs: number,
  taskCost?: number,
): { rows: LimitRow[]; notes: string[]; credits: boolean } {
  const l = u?.limits;
  const rows: LimitRow[] = [];
  for (const [label, w] of [['5-hour session', l?.five_hour], ['Week', l?.seven_day]] as const) {
    const view = windowView(w, nowMs);
    if (!view) continue;
    const d = new Date(view.resetsAt);
    const sameDay = d.toDateString() === new Date(nowMs).toDateString();
    const at = d.toLocaleString(undefined, sameDay ? { hour: 'numeric', minute: '2-digit' } : { weekday: 'short', hour: 'numeric', minute: '2-digit' });
    rows.push({ label, view, when: view.reset ? 'reset' : `resets in ${formatUntil(view.resetsAt, nowMs)}`, at });
  }
  const notes: string[] = [];
  if (u) notes.push(costNote(u, nowMs, taskCost));
  return { rows, notes, credits: usingCredits(l, nowMs) };
}

/** The latest future reset among windows claude reports exhausted (`rejected` or full), else null. Mirrors `PlanLimits::blocked_until`. */
export function blockedUntil(l: PlanLimits | null | undefined, nowMs: number): number | null {
  let best: number | null = null;
  for (const w of [l?.five_hour, l?.seven_day]) {
    if (!w) continue;
    const t = Date.parse(w.resets_at);
    if (Number.isFinite(t) && t > nowMs && (w.status === 'rejected' || w.utilization >= 1) && (best === null || t > best)) best = t;
  }
  return best;
}

/**
 * Chip text for a task a usage limit stopped (`TaskView.limit_resume_at`): when it resumes, from the window's reset
 * when that is later than the next check (checks run at most 30 min apart), else the check. Null when none is pending.
 */
export function limitResumeText(resumeAt: string | null | undefined, limits: PlanLimits | null | undefined, nowMs: number): string | null {
  const at = limitResumeMs(resumeAt, limits, nowMs);
  if (at === null) return null;
  return at > nowMs ? `Usage limit · resumes in ${formatUntil(at, nowMs)}` : 'Usage limit · resuming…';
}

/** When a task a usage limit stopped resumes (ms): see {@link limitResumeText}. Null when none is pending. */
export function limitResumeMs(resumeAt: string | null | undefined, limits: PlanLimits | null | undefined, nowMs: number): number | null {
  if (!resumeAt) return null;
  const check = Date.parse(resumeAt);
  if (!Number.isFinite(check)) return null;
  const reset = blockedUntil(limits, nowMs);
  return reset !== null && reset > check ? reset : check;
}

/**
 * Text of the bar above the composer while a usage-limit resume is pending. With `credits` the plan's limit is reached
 * and going on now would bill extra-usage credits (orochi paused the turn, `pause_on_overage`).
 */
export function limitResumeBarText(at: number, nowMs: number, clock: (ms: number) => string, credits = false): string {
  const what = credits ? 'Paused before using credits' : 'Usage limit';
  return at > nowMs
    ? `${what}: continues on its own at ${clock(at)} (in ${formatUntil(at, nowMs)})`
    : `${what}: continuing now…`;
}
