import { describe, expect, it } from 'vitest';
import { isSnoozed, snoozePresets } from './snooze';

const at = (y: number, mo: number, d: number, h: number, mi = 0) => new Date(y, mo - 1, d, h, mi, 0, 0);
const when = (now: Date, id: string) => {
  const p = snoozePresets(now).find((x) => x.id === id)!;
  return p.body.until ? new Date(p.body.until) : null;
};

describe('snoozePresets', () => {
  it('offers the five presets in order', () => {
    expect(snoozePresets(at(2026, 11, 5, 10)).map((p) => p.id)).toEqual(['hour', 'tonight', 'tomorrow', 'week', 'activity']);
  });
  it('1h, tonight, tomorrow (Thu 10:00)', () => {
    const now = at(2026, 11, 5, 10); // Thursday
    expect(when(now, 'hour')!.getTime() - now.getTime()).toBe(3600_000);
    expect(when(now, 'tonight')).toEqual(at(2026, 11, 5, 18));
    expect(when(now, 'tomorrow')).toEqual(at(2026, 11, 6, 9));
  });
  it('tonight moves later when 18:00 is near or past', () => {
    expect(when(at(2026, 11, 5, 17, 45), 'tonight')).toEqual(at(2026, 11, 5, 21));
    expect(when(at(2026, 11, 5, 22), 'tonight')).toEqual(at(2026, 11, 6, 9));
  });
  it('next week is the following Monday 09:00', () => {
    expect(when(at(2026, 11, 5, 10), 'week')).toEqual(at(2026, 11, 9, 9)); // Thu -> Mon
    expect(when(at(2026, 11, 9, 8), 'week')).toEqual(at(2026, 11, 16, 9)); // Monday -> next Monday
    expect(when(at(2026, 11, 8, 12), 'week')).toEqual(at(2026, 11, 9, 9)); // Sunday -> Monday
  });
  it('until activity has no time', () => {
    expect(snoozePresets().find((p) => p.id === 'activity')!.body).toEqual({ until_activity: true });
  });
  it('every time preset is in the future, at any hour', () => {
    for (let h = 0; h < 24; h++) {
      const now = at(2026, 11, 7, h, 59);
      for (const p of snoozePresets(now)) if (p.body.until) expect(Date.parse(p.body.until)).toBeGreaterThan(now.getTime());
    }
  });
});

describe('isSnoozed', () => {
  const t = Date.parse('2026-01-01T12:00:00Z');
  it('time only', () => {
    expect(isSnoozed({ snoozed_until: '2026-01-01T13:00:00Z', snooze_until_activity: false }, t)).toBe(true);
    expect(isSnoozed({ snoozed_until: '2026-01-01T11:00:00Z', snooze_until_activity: false }, t)).toBe(false);
  });
  it('until activity, with or without a time', () => {
    expect(isSnoozed({ snoozed_until: null, snooze_until_activity: true }, t)).toBe(true);
    expect(isSnoozed({ snoozed_until: '2026-01-01T13:00:00Z', snooze_until_activity: true }, t)).toBe(true);
    expect(isSnoozed({ snoozed_until: '2026-01-01T11:00:00Z', snooze_until_activity: true }, t)).toBe(false);
  });
  it('neither', () => {
    expect(isSnoozed({ snoozed_until: null, snooze_until_activity: false }, t)).toBe(false);
  });
});
