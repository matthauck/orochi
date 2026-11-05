// Snooze presets: 1h, tonight, tomorrow, next week, until activity (docs/api-m3.md "Snooze").

import type { SnoozeBody } from './types';

export interface SnoozePreset {
  id: 'hour' | 'tonight' | 'tomorrow' | 'week' | 'activity';
  label: string;
  body: SnoozeBody;
  /** Human description of the wake-up time. */
  hint: string;
}

const at = (d: Date, h: number, addDays = 0) => {
  const x = new Date(d);
  x.setDate(x.getDate() + addDays);
  x.setHours(h, 0, 0, 0);
  return x;
};

/** Local-time presets relative to `now`. Every `until` is strictly in the future. */
export function snoozePresets(now: Date = new Date()): SnoozePreset[] {
  const hour = new Date(now.getTime() + 3600_000);
  // tonight = 18:00 today; if that is under 30 min away, 21:00; if that too, tomorrow 09:00.
  const soon = now.getTime() + 30 * 60_000;
  let tonight = at(now, 18);
  if (tonight.getTime() < soon) tonight = at(now, 21);
  if (tonight.getTime() < soon) tonight = at(now, 9, 1);
  const tomorrow = at(now, 9, 1);
  // next week = next Monday 09:00 (always a later week than "today", even on Mondays).
  const dow = now.getDay(); // 0 Sun .. 6 Sat
  const toMon = ((8 - dow) % 7) || 7;
  const week = at(now, 9, toMon);
  const fmt = (d: Date) =>
    d.toLocaleString([], { weekday: 'short', hour: 'numeric', minute: '2-digit' });
  return [
    { id: 'hour', label: 'In 1 hour', body: { until: hour.toISOString() }, hint: fmt(hour) },
    { id: 'tonight', label: 'Tonight', body: { until: tonight.toISOString() }, hint: fmt(tonight) },
    { id: 'tomorrow', label: 'Tomorrow', body: { until: tomorrow.toISOString() }, hint: fmt(tomorrow) },
    { id: 'week', label: 'Next week', body: { until: week.toISOString() }, hint: fmt(week) },
    { id: 'activity', label: 'Until new activity', body: { until_activity: true }, hint: 'wakes on any change' },
  ];
}

/** Is a snooze currently active? (same rule as the daemon) */
export function isSnoozed(
  s: { snoozed_until: string | null; snooze_until_activity: boolean },
  now = Date.now(),
): boolean {
  const future = s.snoozed_until !== null && Date.parse(s.snoozed_until) > now;
  if (s.snooze_until_activity) return s.snoozed_until === null || future;
  return future;
}
