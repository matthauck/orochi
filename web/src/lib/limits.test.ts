import { describe, expect, it } from 'vitest';
import { blockedUntil, durationLabel, formatUntil, limitWindows, limitResumeBarText, limitResumeMs, limitResumeText, limitsDetail, limitsTitle, windowView } from './limits';
import type { UsageResponse } from './types';

const NOW = Date.parse('2026-11-14T12:00:00Z');
const z = { input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cache_creation_tokens: 0, cost_usd: 0 };
const win = (utilization: number, resets: string) => ({ utilization, resets_at: resets, status: 'allowed' });

describe('windowView', () => {
  it('rounds utilization to a whole percent and grades it', () => {
    expect(windowView(win(0.164, '2026-11-14T15:00:00Z'), NOW)).toMatchObject({ pct: 16, level: 'ok', reset: false });
    expect(windowView(win(0.85, '2026-11-14T15:00:00Z'), NOW)?.level).toBe('warn');
    expect(windowView(win(0.97, '2026-11-14T15:00:00Z'), NOW)?.level).toBe('err');
  });
  it('reads empty once the window has reset', () => {
    expect(windowView(win(0.9, '2026-11-14T11:00:00Z'), NOW)).toMatchObject({ pct: 0, level: 'ok', reset: true });
  });
  it('clamps and tolerates no window', () => {
    expect(windowView(win(1.4, '2026-11-14T15:00:00Z'), NOW)?.pct).toBe(100);
    expect(windowView(null, NOW)).toBeNull();
  });
});

describe('formatUntil', () => {
  it('picks the two most useful units', () => {
    expect(formatUntil(NOW + 30_000, NOW)).toBe('<1m');
    expect(formatUntil(NOW + 45 * 60_000, NOW)).toBe('45m');
    expect(formatUntil(NOW + 125 * 60_000, NOW)).toBe('2h 05m');
    expect(formatUntil(NOW + (3 * 1440 + 4 * 60) * 60_000, NOW)).toBe('3d 4h');
    expect(formatUntil(NOW - 1, NOW)).toBe('now');
  });
});

describe('limitsTitle', () => {
  it('lists both windows and the cost', () => {
    const u: UsageResponse = {
      days: [{ ...z, date: '2026-11-14', sessions: 1, cost_usd: 1.5 }, { ...z, date: '2026-11-13', sessions: 1, cost_usd: 2 }],
      total: z,
      limits: { five_hour: win(0.16, '2026-11-14T14:05:00Z'), seven_day: win(0.5, '2026-11-17T12:00:00Z'), using_overage: false, updated_at: '' },
    };
    expect(limitsTitle(u, NOW, 0.8).split('\n')).toEqual([
      '5-hour window: 16% used, resets in 2h 05m',
      'Weekly window: 50% used, resets in 3d 0h',
      'API-equivalent cost: $0.80 this task, $1.50 today',
    ]);
  });
  it('leaves the task out when it has spent nothing', () => {
    const u: UsageResponse = {
      days: [{ ...z, date: '2026-11-14', sessions: 1, cost_usd: 1.5 }],
      total: z,
      limits: { five_hour: win(0.16, '2026-11-14T11:05:00Z'), seven_day: null, using_overage: false, updated_at: '' },
    };
    expect(limitsTitle(u, NOW, 0).split('\n').at(-1)).toBe('API-equivalent cost: $1.50 today');
  });
});

describe('limitsDetail', () => {
  it('has a row per reported window and the notes', () => {
    const u: UsageResponse = {
      days: [],
      total: z,
      limits: { five_hour: win(0.16, '2026-11-14T14:05:00Z'), seven_day: null, using_overage: true, updated_at: '' },
    };
    const d = limitsDetail(u, NOW);
    expect(d.rows.map((r) => [r.label, r.view.pct, r.when])).toEqual([['5-hour session', 16, 'resets in 2h 05m']]);
    expect(d.credits).toBe(true);
    expect(d.notes).toHaveLength(1);
    expect(limitsTitle(u, NOW)).toContain('using extra-usage credits');
    // A window that rolled over since the report brings the plan's allowance back.
    expect(limitsDetail(u, Date.parse('2026-11-14T15:00:00Z')).credits).toBe(false);
  });
});

describe('limit auto-resume', () => {
  const rejected = (resets: string) => ({ ...win(0.4, resets), status: 'rejected' });
  it('blockedUntil takes exhausted future windows only', () => {
    const l = { five_hour: win(1, '2026-11-14T13:00:00Z'), seven_day: rejected('2026-11-15T12:00:00Z'), using_overage: false, updated_at: '' };
    expect(blockedUntil(l, NOW)).toBe(Date.parse('2026-11-15T12:00:00Z'));
    expect(blockedUntil({ ...l, seven_day: win(0.5, '2026-11-15T12:00:00Z') }, NOW)).toBe(Date.parse('2026-11-14T13:00:00Z'));
    expect(blockedUntil(l, Date.parse('2026-11-16T00:00:00Z'))).toBeNull();
  });
  it('shows the reset when it is later than the next check', () => {
    const l = { five_hour: rejected('2026-11-14T14:05:00Z'), seven_day: null, using_overage: false, updated_at: '' };
    expect(limitResumeText('2026-11-14T12:30:00Z', l, NOW)).toBe('Usage limit · resumes in 2h 05m');
    expect(limitResumeText('2026-11-14T12:30:00Z', null, NOW)).toBe('Usage limit · resumes in 30m');
    expect(limitResumeText('2026-11-14T11:59:00Z', null, NOW)).toBe('Usage limit · resuming…');
    expect(limitResumeText(null, l, NOW)).toBeNull();
  });
  it('bar text names the time and how long until it', () => {
    const at = Date.parse('2026-11-14T14:05:00Z');
    expect(limitResumeBarText(at, NOW, () => '2:05 PM')).toBe('Usage limit: continues on its own at 2:05 PM (in 2h 05m)');
    expect(limitResumeBarText(NOW - 1, NOW, () => 'x')).toBe('Usage limit: continuing now…');
    expect(limitResumeBarText(at, NOW, () => '2:05 PM', true)).toBe('Paused before using credits: continues on its own at 2:05 PM (in 2h 05m)');
    expect(limitResumeMs('2026-11-14T12:30:00Z', null, NOW)).toBe(Date.parse('2026-11-14T12:30:00Z'));
  });
});

describe('codex windows', () => {
  const cw = (u: number, resets: string, mins: number, status = 'allowed') => ({ utilization: u, resets_at: resets, status, duration_mins: mins });
  const codex = {
    five_hour: null,
    seven_day: null,
    windows: [cw(0.4, '2026-12-01T00:00:00Z', 43200), cw(0.97, '2026-11-14T15:00:00Z', 300, 'rejected'), cw(0.1, '2026-11-20T00:00:00Z', 10080), cw(0, '2026-11-17T00:00:00Z', 4320)],
    using_overage: false,
    updated_at: '',
  };
  const u: UsageResponse = { days: [], total: z, vendor_limits: { open_ai: codex } };
  it('labels a window from its length', () => {
    expect([300, 10080, 43200, 4320, 120, 45].map(durationLabel)).toEqual(['5h', 'weekly', 'monthly', '3d', '2h', '45m']);
  });
  it('lists windows shortest first with their labels, a 30-day one as monthly', () => {
    expect(limitWindows(codex).map((w) => w.label)).toEqual(['5-hour session', '3d window', 'Weekly', 'Monthly']);
    const d = limitsDetail(u, NOW, undefined, 'open_ai');
    expect(d.rows.map((r) => [r.label, r.view.pct])).toEqual([['5-hour session', 97], ['3d window', 0], ['Weekly', 10], ['Monthly', 40]]);
    expect(limitsTitle(u, NOW, undefined, 'open_ai').split('\n')[3]).toBe('Monthly window: 40% used, resets in 16d 12h');
  });
  it('keeps vendors apart', () => {
    expect(limitsDetail(u, NOW).rows).toEqual([]);
    expect(blockedUntil(codex, NOW)).toBe(Date.parse('2026-11-14T15:00:00Z'));
  });
});
