import { describe, expect, it } from 'vitest';
import { formatUntil, limitsTitle, windowView } from './limits';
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
    expect(limitsTitle(u, NOW).split('\n')).toEqual([
      '5-hour window: 16% used, resets in 2h 05m',
      'Weekly window: 50% used, resets in 3d 0h',
      'API-equivalent cost: $1.50 today, $3.50 in 30 days',
    ]);
  });
});
