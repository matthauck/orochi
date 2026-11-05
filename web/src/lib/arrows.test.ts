import { describe, expect, it } from 'vitest';
import { DEFAULT_BINDINGS, SequenceMatcher } from './keymap';

describe('arrow keys', () => {
  const m = () => new SequenceMatcher(DEFAULT_BINDINGS);
  it('left only fires from the pane, right only from the list', () => {
    expect(m().feed('left', ['pane']).kind).toBe('match');
    expect(m().feed('left', ['list']).kind).toBe('none');
    expect(m().feed('right', ['list'])).toMatchObject({ kind: 'match', command: 'focus.pane' });
    expect(m().feed('right', ['pane']).kind).toBe('none');
  });
  it('up / down share the j / k commands; home / end jump', () => {
    expect(m().feed('down', ['list'])).toMatchObject({ command: 'nav.down' });
    expect(m().feed('up', ['list'])).toMatchObject({ command: 'nav.up' });
    expect(m().feed('home', ['list'])).toMatchObject({ command: 'nav.top' });
    expect(m().feed('end', ['list'])).toMatchObject({ command: 'nav.bottom' });
  });
});
