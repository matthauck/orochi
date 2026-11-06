import { describe, expect, it } from 'vitest';
import { contextLabel, contextLevel, contextTitle, costTitle, formatCost, formatTokens, totalCost } from './usage';
import type { TaskUsage } from './types';

const u = (over: Partial<TaskUsage> = {}): TaskUsage => ({
  context_tokens: 84_100, context_window: 200_000, context_window_assumed: false, context_pct: 42.1,
  cost_usd: 0.42, input_tokens: 1200, output_tokens: 3400, cache_read_tokens: 150_000, cache_write_tokens: 20_000, ...over,
});

describe('thresholds', () => {
  it('warns above 80 and errors above 95', () => {
    expect(contextLevel(null)).toBe('ok');
    expect(contextLevel(80)).toBe('ok');
    expect(contextLevel(80.1)).toBe('warn');
    expect(contextLevel(95)).toBe('warn');
    expect(contextLevel(95.1)).toBe('err');
    expect(contextLevel(120)).toBe('err');
  });
});

describe('formatting', () => {
  it('formats tokens', () => {
    expect(formatTokens(842)).toBe('842');
    expect(formatTokens(84_100)).toBe('84.1k');
    expect(formatTokens(200_000)).toBe('200k');
    expect(formatTokens(1_000_000)).toBe('1M');
    expect(formatTokens(1_250_000)).toBe('1.3M');
  });
  it('formats cost', () => {
    expect(formatCost(0)).toBe('—');
    expect(formatCost(null)).toBe('—');
    expect(formatCost(0.004)).toBe('<$0.01');
    expect(formatCost(0.424)).toBe('$0.42');
    expect(formatCost(12.5)).toBe('$12.50');
    expect(formatCost(321.9)).toBe('$322');
  });
  it('labels context', () => {
    expect(contextLabel(u())).toBe('42%');
    expect(contextLabel(u({ context_pct: 4.26 }))).toBe('4.3%');
    expect(contextLabel(u({ context_window_assumed: true }))).toBe('~42%');
    expect(contextLabel(u({ context_pct: null, context_window: null }))).toBe('84.1k');
    expect(contextLabel(u({ context_tokens: null, context_pct: null }))).toBeNull();
    expect(contextLabel(undefined)).toBeNull();
  });
  it('explains in tooltips', () => {
    expect(contextTitle(u())).toContain('84.1k / 200k');
    expect(contextTitle(u())).toContain('compacts automatically');
    expect(contextTitle(u({ context_window_assumed: true }))).toContain('assumed');
    expect(costTitle(u())).toContain('$0.42');
    expect(costTitle(u())).toContain('150k cache read');
  });
  it('totals cost, ignoring tasks without usage', () => {
    expect(totalCost([{ usage: u() }, { usage: u({ cost_usd: 1 }) }, {}])).toBeCloseTo(1.42);
  });
});
