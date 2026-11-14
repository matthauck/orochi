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

/** Multi-line hover text: both windows, then the API-equivalent cost (today, last 30 days). */
export function limitsTitle(u: UsageResponse | null, nowMs: number): string {
  const l: PlanLimits | undefined = u?.limits;
  const lines = [line('5-hour window', l?.five_hour, nowMs), line('Weekly window', l?.seven_day, nowMs)].filter(
    (s): s is string => s != null,
  );
  if (l?.using_overage) lines.push('Using overage credits');
  if (u) {
    const today = u.days.find((d) => d.date === utcDay(nowMs))?.cost_usd ?? 0;
    const month = u.days.reduce((a, d) => a + d.cost_usd, 0);
    lines.push(`API-equivalent cost: ${formatCost(today)} today, ${formatCost(month)} in 30 days`);
  }
  return lines.join('\n');
}
