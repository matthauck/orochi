import { describe, expect, it } from 'vitest';
import { DEFAULT_BINDINGS, SequenceMatcher, formatKeys, nextKeys, normalizeKey, type Binding } from './keymap';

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
      const sc = b.scope ? [b.scope] : [];
      let r = k.feed(toks[0], sc);
      for (const t of toks.slice(1)) r = k.feed(t, sc);
      expect(r).toMatchObject({ kind: 'match', command: b.command });
    }
  });
});

describe('scoped bindings', () => {
  it('`s` snoozes in the list but sends a comment on a focused comment', () => {
    expect(m().feed('s', ['list'])).toMatchObject({ kind: 'match', command: 'task.snooze' });
    expect(m().feed('s', ['comment', 'diff', 'pane'])).toMatchObject({ kind: 'match', command: 'comment.send' });
    expect(m().feed('s', ['pane'])).toMatchObject({ kind: 'match', command: 'task.snooze' });
    expect(m().feed('s', ['diff'])).toMatchObject({ kind: 'none' });
    expect(m().feed('s', [])).toMatchObject({ kind: 'none' });
  });
  it('v / c only exist in the diff scope', () => {
    expect(m().feed('v', ['diff', 'pane'])).toMatchObject({ kind: 'match', command: 'diff.select' });
    expect(m().feed('c', ['diff'])).toMatchObject({ kind: 'match', command: 'diff.comment' });
    expect(m().feed('v', ['pane', 'list']).kind).toBe('none');
    expect(m().feed('c', ['list']).kind).toBe('none');
  });
  it('esc cancels selection when selecting, else goes back; ordering decides', () => {
    expect(m().feed('esc', ['select', 'diff', 'pane'])).toMatchObject({ command: 'diff.cancel' });
    expect(m().feed('esc', ['diff', 'pane'])).toMatchObject({ command: 'pane.back' });
  });
  it('ctrl-enter sends only with the pane scope; global bindings stay live everywhere', () => {
    expect(m().feed('ctrl-enter', ['pane'])).toMatchObject({ command: 'comments.send' });
    expect(m().feed('ctrl-enter', ['list']).kind).toBe('none');
    expect(m().feed('j', ['comment'])).toMatchObject({ command: 'nav.down' });
    expect(m().feed('ctrl-k', [])).toMatchObject({ command: 'palette.open' });
  });
  it('multi-key scoped sequences: dd deletes a comment, [c ]c navigate', () => {
    const k = m();
    expect(k.feed('d', ['comment']).kind).toBe('pending');
    expect(k.feed('d', ['comment'])).toMatchObject({ command: 'comment.delete' });
    expect(m().feed('d', ['diff']).kind).toBe('none');
    const k2 = m();
    k2.feed(']', ['diff']);
    expect(k2.feed('c', ['diff'])).toMatchObject({ command: 'comment.next' });
  });
  it('no two bindings share the same keys within one scope or against an unscoped binding', () => {
    const seen = new Map<string, string[]>();
    for (const b of DEFAULT_BINDINGS) seen.set(b.keys, [...(seen.get(b.keys) ?? []), b.scope ?? '*']);
    for (const [keys, scopes] of seen) {
      expect(new Set(scopes).size, `${keys}: ${scopes}`).toBe(scopes.length);
      // an unscoped binding must not be shadowed by a scoped one unless intended (esc; y / x on a focused draft;
      // 1 / 2 and [f / ]f inside an open PR, where no task is open so the task meaning is moot)
      if (scopes.includes('*') && scopes.length > 1) expect(['esc', 'y', 'x', '1', '2', '[ f', '] f'], keys).toContain(keys);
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

describe('task settings commands', () => {
  it('space m / M / e open the mode, model and effort pickers', () => {
    for (const [key, command] of [['m', 'task.set_mode'], ['M', 'task.set_model'], ['e', 'task.set_effort']] as const) {
      const k = m();
      k.feed('space', ['list']);
      expect(k.feed(key, ['list'])).toMatchObject({ kind: 'match', command });
    }
  });
});

describe('M4 draft scope', () => {
  it('y / x approve / discard a focused draft, and stay permission keys otherwise', () => {
    expect(m().feed('y', ['draft', 'list'])).toMatchObject({ kind: 'match', command: 'draft.approve' });
    expect(m().feed('x', ['draft', 'pane'])).toMatchObject({ kind: 'match', command: 'draft.discard' });
    expect(m().feed('e', ['draft'])).toMatchObject({ kind: 'match', command: 'draft.edit' });
    expect(m().feed('y', ['list'])).toMatchObject({ kind: 'match', command: 'permission.allow' });
    expect(m().feed('x', ['pane'])).toMatchObject({ kind: 'match', command: 'permission.deny' });
    // e is not bound outside the draft/comment scopes
    expect(m().feed('e', ['list']).kind).toBe('none');
  });
  it('space d / space u open the drafts and rules views', () => {
    const k = m();
    k.feed('space');
    expect(k.feed('d')).toMatchObject({ kind: 'match', command: 'view.drafts' });
    k.feed('space');
    expect(k.feed('u')).toMatchObject({ kind: 'match', command: 'rules.open' });
  });
});

describe('archive / delete bindings', () => {
  it('maps A / U / X / space A / g a to the archive commands', () => {
    const feed = (...ks: string[]) => {
      const k = m();
      let r = k.feed(ks[0]);
      for (const x of ks.slice(1)) r = k.feed(x);
      return r;
    };
    expect(feed('A')).toMatchObject({ kind: 'match', command: 'task.archive' });
    expect(feed('U')).toMatchObject({ kind: 'match', command: 'task.unarchive' });
    expect(feed('X')).toMatchObject({ kind: 'match', command: 'task.delete' });
    expect(feed('space', 'A')).toMatchObject({ kind: 'match', command: 'tasks.archive_done' });
    expect(feed('g', 'a')).toMatchObject({ kind: 'match', command: 'view.showArchived' });
    // lowercase keys keep their old meaning
    expect(feed('space', 'a')).toMatchObject({ command: 'pr.address' });
  });
});

describe('nextKeys', () => {
  const title = (c: string) => `T:${c}`;
  const b = (keys: string, command: string): Binding => ({ keys, command });
  it('lists next keys sorted, deduped, with groups for deeper prefixes', () => {
    const cands = [b('space i', 'a'), b('space R', 'r'), b('space a', 'z'), b('space 1', 'n'), b('space space', 'p'), b('space x y', 'd'), b('space x z', 'e'), b('space i', 'dup')];
    expect(nextKeys(['space'], cands, title)).toEqual([
      { key: 'a', label: 'T:z' },
      { key: 'i', label: 'T:a' },
      { key: 'x', label: '+2 more…' },
      { key: 'R', label: 'T:r' },
      { key: '1', label: 'T:n' },
      { key: 'space', label: 'T:p' },
    ]);
  });
  it('hides unavailable commands and ignores other prefixes', () => {
    const cands = [b('g a', 'x'), b('g b', 'y'), b('h c', 'z')];
    expect(nextKeys(['g'], cands, title, (c) => c !== 'x')).toEqual([{ key: 'b', label: 'T:y' }]);
  });
  it('works from a real matcher', () => {
    const r = m().feed('g', ['list']);
    expect(r.kind).toBe('pending');
    if (r.kind === 'pending') expect(nextKeys(r.keys, r.candidates, title).map((k) => k.key)).toContain('g');
  });
});
