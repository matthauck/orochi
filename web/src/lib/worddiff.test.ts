import { describe, expect, it } from 'vitest';
import type { DiffLine } from './types';
import { markRanges, pairRanges, wordDiff } from './worddiff';

const slice = (s: string, r: [number, number][]) => r.map(([a, b]) => s.slice(a, b));

describe('wordDiff', () => {
  it('finds the changed words of a long prose line', () => {
    const a = 'The quick brown fox jumps over the lazy dog near the river bank.';
    const b = 'The quick red fox leaps over the lazy dog near the river bank.';
    const d = wordDiff(a, b)!;
    expect(slice(a, d.old)).toEqual(['brown', 'jumps']);
    expect(slice(b, d.new)).toEqual(['red', 'leaps']);
  });
  it('joins adjacent changed words across the space between them', () => {
    const a = 'keep one two keep';
    const b = 'keep three four keep';
    expect(slice(b, wordDiff(a, b)!.new)).toEqual(['three four']);
  });
  it('marks the words, not the spaces around them', () => {
    const a = 'Resetting here instead of remounting keeps';
    const b = 'Resetting here instead of remounting keeps the';
    expect(slice(b, wordDiff(a, b)!.new)).toEqual(['the']);
  });
  it('gives up on a rewritten line', () => {
    expect(wordDiff('completely different text here', 'nothing alike at all, really')).toBeNull();
  });
});

describe('pairRanges', () => {
  it('pairs the i-th deletion with the i-th addition of a run', () => {
    const l = (kind: DiffLine['kind'], text: string): DiffLine => ({ kind, old: null, new: null, text });
    const lines = [l('ctx', 'x'), l('del', 'a b c d'), l('add', 'a b X d'), l('ctx', 'y')];
    const m = pairRanges(lines);
    expect(slice('a b X d', m.get(lines[2])!)).toEqual(['X']);
    expect(m.has(lines[0])).toBe(false);
  });
});

describe('markRanges', () => {
  it('wraps characters across tags and entities', () => {
    const html = '<span class="k">if</span> a &lt; b';
    // plain text: "if a < b" — mark "f a <"
    expect(markRanges(html, [[1, 6]])).toBe(
      '<span class="k">i<mark class="wd">f</mark></span><mark class="wd"> a &lt;</mark> b',
    );
  });
  it('leaves html alone without ranges', () => {
    expect(markRanges('<b>x</b>', [])).toBe('<b>x</b>');
  });
});
