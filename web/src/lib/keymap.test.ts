import { describe, expect, it } from 'vitest';
import { DEFAULT_BINDINGS, SequenceMatcher, formatKeys, normalizeKey } from './keymap';

const m = () => new SequenceMatcher(DEFAULT_BINDINGS);

describe('normalizeKey', () => {
  it('names special keys and modifiers', () => {
    expect(normalizeKey({ key: 'Escape' })).toBe('esc');
    expect(normalizeKey({ key: ' ' })).toBe('space');
    expect(normalizeKey({ key: 'k', ctrlKey: true })).toBe('ctrl-k');
    expect(normalizeKey({ key: 'k', metaKey: true })).toBe('ctrl-k');
    expect(normalizeKey({ key: 'D', shiftKey: true })).toBe('D');
    expect(normalizeKey({ key: 'Enter', ctrlKey: true })).toBe('ctrl-enter');
    expect(normalizeKey({ key: 'Shift' })).toBeNull();
  });
});

describe('SequenceMatcher', () => {
  it('matches single keys immediately', () => {
    expect(m().feed('j')).toEqual({ kind: 'match', command: 'nav.down', keys: ['j'] });
    expect(m().feed('ctrl-k')).toMatchObject({ kind: 'match', command: 'palette.open' });
  });

  it('matches multi-key sequences', () => {
    const k = m();
    expect(k.feed('space').kind).toBe('pending');
    expect(k.feed('i')).toMatchObject({ kind: 'match', command: 'view.inbox' });
    expect(k.feed('g').kind).toBe('pending');
    expect(k.feed('g')).toMatchObject({ kind: 'match', command: 'nav.top' });
    expect(k.feed(']').kind).toBe('pending');
    expect(k.feed('t')).toMatchObject({ kind: 'match', command: 'diff.nextTurn' });
  });

  it('space space opens the palette', () => {
    const k = m();
    k.feed('space');
    expect(k.feed('space')).toMatchObject({ kind: 'match', command: 'palette.open' });
  });

  it('an invalid continuation restarts as a fresh sequence', () => {
    const k = m();
    k.feed('g');
    expect(k.feed('j')).toMatchObject({ kind: 'match', command: 'nav.down' });
    expect(k.pending).toEqual([]);
  });

  it('unknown keys do not match and clear state', () => {
    const k = m();
    expect(k.feed('q').kind).toBe('none');
    k.feed('space');
    expect(k.feed('q').kind).toBe('none');
    expect(k.pending).toEqual([]);
  });

  it('exact-and-prefix bindings wait, and flush fires the exact one', () => {
    const k = new SequenceMatcher([
      { keys: 'g', command: 'one' },
      { keys: 'g g', command: 'two' },
    ]);
    const r = k.feed('g');
    expect(r).toMatchObject({ kind: 'pending', exact: 'one' });
    expect(k.flush()).toBe('one');
    expect(k.feed('g').kind).toBe('pending');
    expect(k.feed('g')).toMatchObject({ kind: 'match', command: 'two' });
  });

  it('every default binding is reachable', () => {
    for (const b of DEFAULT_BINDINGS) {
      const k = new SequenceMatcher(DEFAULT_BINDINGS);
      const toks = b.keys.split(' ');
      let r = k.feed(toks[0]);
      for (const t of toks.slice(1)) r = k.feed(t);
      expect(r).toMatchObject({ kind: 'match', command: b.command });
    }
  });
});

describe('formatKeys', () => {
  it('compacts single-char sequences', () => {
    expect(formatKeys('g g')).toBe('gg');
    expect(formatKeys('[ t')).toBe('[t');
    expect(formatKeys('space i')).toBe('space i');
    expect(formatKeys('ctrl-k')).toBe('⌃k');
  });
});
