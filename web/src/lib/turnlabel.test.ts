import { describe, expect, it } from 'vitest';
import { statsText, turnEnds, turnTitle } from './turnlabel';

describe('turn labels', () => {
  it('formats stats', () => {
    expect(statsText({ files: 4, additions: 30, deletions: 5 })).toBe('4 files +30 −5');
    expect(statsText({ files: 1, additions: 2, deletions: 0 })).toBe('1 file +2 −0');
    expect(statsText({ files: 0, additions: 0, deletions: 0 })).toBe('no changes');
    expect(statsText(null)).toBeNull();
  });
  it('prefers the prompt, then the summary', () => {
    expect(turnTitle({ prompt: 'fix the race', summary: 'Fixed it' })).toBe('fix the race');
    expect(turnTitle({ prompt: null, summary: 'Fixed it' })).toBe('Fixed it');
    expect(turnTitle({ prompt: '  ', summary: null })).toBeNull();
  });
  it('places each turn after its last block', () => {
    const times = ['2026-01-01T00:00:00Z', '2026-01-01T00:01:00Z', '2026-01-01T00:05:00Z', '2026-01-01T00:06:00Z'];
    const turns = [
      { n: 2, created_at: '2026-01-01T00:07:00Z' },
      { n: 1, created_at: '2026-01-01T00:02:00Z' },
      { n: 0, created_at: '2025-12-31T00:00:00Z' },
    ];
    expect([...turnEnds(times, turns)]).toEqual([[1, [1]], [3, [2]]]);
  });
});
