import { describe, expect, it } from 'vitest';
import { acceptSlash, filterSlash, moveSelection, orochiSlash, slashPlacement, slashTrigger, withOrochiSlash } from './slash';
import type { Completions } from './types';

const C: Completions = {
  source: 'session',
  skills: [
    { name: 'code-review', description: 'Review the diff' },
    { name: 'design:ux-copy' },
    { name: 'simplify' },
  ],
  commands: [{ name: 'compact' }, { name: 'context' }],
};

describe('slashTrigger', () => {
  it('fires at the start of the box and after whitespace / newlines', () => {
    expect(slashTrigger('/co', 3)).toEqual({ start: 0, end: 3, query: 'co' });
    expect(slashTrigger('please /co', 10)).toEqual({ start: 7, end: 10, query: 'co' });
    expect(slashTrigger('line one\n/si', 12)).toEqual({ start: 9, end: 12, query: 'si' });
    expect(slashTrigger('/', 1)).toEqual({ start: 0, end: 1, query: '' });
  });
  it('uses the text before the caret only', () => {
    expect(slashTrigger('/compact later', 4)).toEqual({ start: 0, end: 4, query: 'com' });
  });
  it('does not fire mid-word, for paths, or once the token is finished', () => {
    expect(slashTrigger('a/b', 3)).toBeNull();
    expect(slashTrigger('see /usr/bin', 12)).toBeNull();
    expect(slashTrigger('/compact ', 9)).toBeNull();
    expect(slashTrigger('hello', 5)).toBeNull();
    expect(slashTrigger('', 0)).toBeNull();
  });
});

describe('filterSlash', () => {
  it('lists everything for an empty query, skills first, capped', () => {
    const r = filterSlash(C, '');
    expect(r.map((x) => x.name)).toEqual(['code-review', 'design:ux-copy', 'simplify', 'compact', 'context']);
    expect(r[0].kind).toBe('skill');
    expect(r[3].kind).toBe('command');
    expect(filterSlash(C, '', 2)).toHaveLength(2);
  });
  it('fuzzy matches names and reports highlight indices', () => {
    const r = filterSlash(C, 'cr');
    expect(r[0].name).toBe('code-review');
    expect(r[0].indices).toEqual([0, 5]);
    expect(filterSlash(C, 'ux').map((x) => x.name)).toEqual(['design:ux-copy']);
  });
  it('prefers a prefix match and keeps the description', () => {
    const r = filterSlash(C, 'co');
    expect(r[0].name).toBe('code-review');
    expect(r.map((x) => x.name)).toContain('compact');
    expect(r[0].description).toBe('Review the diff');
  });
  it('returns nothing for no match or no data', () => {
    expect(filterSlash(C, 'zzz')).toEqual([]);
    expect(filterSlash(null, 'a')).toEqual([]);
  });
});

describe('acceptSlash', () => {
  it('replaces the token and puts the caret after the trailing space', () => {
    const t = slashTrigger('hi /co', 6)!;
    expect(acceptSlash('hi /co', t, 'compact')).toEqual({ text: 'hi /compact ', caret: 12 });
  });
  it('does not double the space when one follows', () => {
    const t = slashTrigger('/co rest', 3)!;
    expect(acceptSlash('/co rest', t, 'compact')).toEqual({ text: '/compact rest', caret: 9 });
  });
});

describe('moveSelection', () => {
  it('wraps both ways', () => {
    expect(moveSelection(0, -1, 3)).toBe(2);
    expect(moveSelection(2, 1, 3)).toBe(0);
    expect(moveSelection(0, 1, 0)).toBe(0);
  });
});

describe('slashPlacement', () => {
  const box = (top: number, bottom: number) => ({ top, bottom, left: 10, width: 300 });
  it('opens below when there is room', () => {
    expect(slashPlacement(box(100, 240), 900)).toEqual({ side: 'below', top: 246, left: 10, width: 300, maxHeight: 320 });
  });
  it('stays below with a capped height while a useful list fits there', () => {
    const p = slashPlacement(box(100, 600), 800);
    expect(p.side).toBe('below');
    expect(p.maxHeight).toBe(800 - 600 - 6 - 8);
  });
  it('flips above near the bottom of the viewport', () => {
    expect(slashPlacement(box(500, 760), 800)).toEqual({ side: 'above', bottom: 800 - 500 + 6, left: 10, width: 300, maxHeight: 320 });
  });
  it('never asks for less than a sliver', () => {
    expect(slashPlacement(box(5, 795), 800).maxHeight).toBe(80);
  });
});

describe('orochi slash commands', () => {
  it('are the whole message only', () => {
    expect(orochiSlash(' /rewind \n')).toBe('task.rewind');
    expect(orochiSlash('/fork')).toBe('task.fork');
    expect(orochiSlash('/rewind please')).toBeNull();
    expect(orochiSlash('/forks')).toBeNull();
    expect(orochiSlash('rewind')).toBeNull();
  });
  it('join the completions, replacing a same-named agent command', () => {
    const c = withOrochiSlash({
      skills: [{ name: 'pdf' }],
      commands: [{ name: 'fork', description: 'theirs' }, { name: 'review' }],
      source: 'session',
    });
    expect(c.commands.map((x) => x.name)).toEqual(['rewind', 'fork', 'review']);
    expect(c.commands[1].description).toContain('orochi');
    expect(c.skills).toHaveLength(1);
    expect(withOrochiSlash(null).commands).toHaveLength(2);
  });
});

describe('withOrochiSlash capabilities', () => {
  const agent = { skills: [{ name: 'review', description: '' }], commands: [{ name: 'compact', description: '' }], source: 'scan' as const };
  it('drops the agent commands and unsupported orochi ones', () => {
    const c = withOrochiSlash(agent, { slash_commands: false, rewind: false, fork: false });
    expect(c.commands).toEqual([]);
    expect(c.skills).toEqual([]);
    expect(withOrochiSlash(agent, { slash_commands: true, rewind: true, fork: false }).commands.map((x) => x.name)).toEqual(['rewind', 'compact']);
  });
});
