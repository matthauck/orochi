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
    expect(k.feed('t')).toMatchObject({ kind: 'match', command: 'palette.tasks' });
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
  it('snooze lives at `space s`; bare `s` only sends a focused comment', () => {
    const x = m(); x.feed('space', ['list']);
    expect(x.feed('s', ['list'])).toMatchObject({ kind: 'match', command: 'task.snooze' });
    expect(m().feed('s', ['comment', 'diff', 'pane'])).toMatchObject({ kind: 'match', command: 'comment.send' });
    expect(m().feed('s', ['list'])).toMatchObject({ kind: 'none' });
    expect(m().feed('s', ['pane'])).toMatchObject({ kind: 'none' });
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
      // an unscoped binding must not be shadowed by a scoped one unless intended (esc;
      // 1 / 2 inside an open PR, where no task is open so the task meaning is moot; enter, n, / and
      // j / k / arrows while the diff file tree or the find bar has the keyboard; i / enter on the Terminal tab;
      // j / k / arrows / enter / u on the Report tab, where u undoes a response: marking a PR read means nothing there)
      if (scopes.includes('*') && scopes.length > 1) expect(['esc', 'y', 'x', '1', '2', 'enter', 'i', 'n', '/', 'j', 'k', 'down', 'up', 'space a', 'space A', 'u', 'home', 'end', 'pagedown', 'pageup'], keys).toContain(keys);
    }
  });
});

describe('formatKeys', () => {
  it('compacts single-char sequences', () => {
    expect(formatKeys('g g')).toBe('gg');
    expect(formatKeys('[ t')).toBe('[t');
    expect(formatKeys('space f')).toBe('space f');
    expect(formatKeys('ctrl-k')).toBe('⌃k');
  });
});

describe('task settings commands', () => {
  it('space m / M / E open the mode, model and effort pickers', () => {
    for (const [key, command] of [['m', 'task.set_mode'], ['M', 'task.set_model'], ['E', 'task.set_effort']] as const) {
      const k = m();
      k.feed('space', ['list']);
      expect(k.feed(key, ['list'])).toMatchObject({ kind: 'match', command });
    }
  });
});

const feedSeq = (scopes: string[] | undefined, ...ks: string[]) => {
  const k = m();
  let r = k.feed(ks[0], scopes);
  for (const x of ks.slice(1)) r = k.feed(x, scopes);
  return r;
};

describe('g = go', () => {
  it('maps navigation only', () => {
    expect(feedSeq(undefined, 'g', 'i')).toMatchObject({ command: 'view.inbox' });
    expect(feedSeq(undefined, 'g', 't')).toMatchObject({ command: 'view.tasks' });
    expect(feedSeq(undefined, 'g', 'p')).toMatchObject({ command: 'view.prs' });
    expect(feedSeq(undefined, 'g', 'u')).toMatchObject({ command: 'rules.open' });
    expect(feedSeq(undefined, 'g', 'r')).toMatchObject({ command: 'view.repos' });
    expect(feedSeq(undefined, 'g', 's')).toMatchObject({ command: 'view.forge' });
    expect(feedSeq(undefined, 'g', 'o')).toMatchObject({ command: 'pr.forge' });
    expect(feedSeq(undefined, 'g', 'g')).toMatchObject({ command: 'nav.top' });
    expect(feedSeq(undefined, 'g', 'e')).toMatchObject({ command: 'nav.bottom' });
  });
  it('every g binding is navigation', () => {
    const nav = new Set(['diff.tree.focus', 'view.inbox', 'view.tasks', 'view.prs', 'view.repos', 'view.forge', 'rules.open', 'pr.forge', 'nav.top', 'nav.bottom']);
    for (const b of DEFAULT_BINDINGS.filter((x) => x.keys.startsWith('g '))) expect(nav.has(b.command), b.keys).toBe(true);
  });
});

describe('space = pickers and actions', () => {
  it('pickers and the actions on the thing in front of you', () => {
    const want: Record<string, string> = {
      space: 'palette.open', t: 'palette.tasks', p: 'palette.prs', r: 'task.rename', m: 'task.set_mode', M: 'task.set_model',
      E: 'task.set_effort', w: 'pr.workOn', A: 'task.archiveToggle', c: 'comments.tray', n: 'comments.note',
      z: 'task.rewind', F: 'task.fork',
    };
    for (const [key, command] of Object.entries(want)) expect(feedSeq(['list'], 'space', key), key).toMatchObject({ command });
  });
});

describe('removed bindings stay removed', () => {
  it('are palette-only now', () => {
    const gone = ['g b', 'space i', 'space b', 'space l', 'space o', 'space u', 'space R', 'space v', 'g a', 'U', 'X', 'S', 'g R', 'z a', 'g d', 'g x', '*', 'm', 'ctrl-r'];
    const have = new Set(DEFAULT_BINDINGS.map((b) => b.keys));
    for (const k of gone) expect(have.has(k), k).toBe(false);
    expect(DEFAULT_BINDINGS.some((b) => b.command === 'prs.table')).toBe(false);
    // Review / address feedback are palette commands; `space w` is the one PR session key.
    expect(DEFAULT_BINDINGS.some((b) => b.command === 'pr.review' || b.command === 'pr.address')).toBe(false);
  });
  it('y / x stay permission keys, archive is space A', () => {
    expect(m().feed('y', ['list'])).toMatchObject({ kind: 'match', command: 'permission.allow' });
    expect(m().feed('x', ['pane'])).toMatchObject({ kind: 'match', command: 'permission.deny' });
    expect(m().feed('A').kind).toBe('none');
    const k = m();
    k.feed('space');
    expect(k.feed('A')).toMatchObject({ command: 'task.archiveToggle' });
  });
});

describe('availability-filtered prefixes', () => {
  it('a prefix with no live continuation is not a prefix, and does not swallow the key', () => {
    const none = () => false;
    // `z` has no bindings; `d` is only live in the comment scope; `space` with nothing available is dead
    expect(m().feed('d', ['comment'], none).kind).toBe('none');
    expect(m().feed('space', ['list'], (c) => c === 'palette.tasks').kind).toBe('pending');
    const k = m();
    expect(k.feed('space', ['list'], (c) => c.startsWith('nothing')).kind).toBe('none');
    // the next key then acts on its own
    expect(k.feed('j', ['list'], none)).toMatchObject({ kind: 'match', command: 'nav.down' });
  });
  it('only available continuations are offered and reachable', () => {
    const av = (c: string) => c === 'view.inbox';
    const r = m().feed('g', ['list'], av);
    expect(r.kind).toBe('pending');
    if (r.kind !== 'pending') return;
    expect(nextKeys(r.keys, r.candidates, (c) => c, av)).toEqual([{ key: 'i', label: 'view.inbox' }]);
    const k = m();
    k.feed('g', ['list'], av);
    expect(k.feed('t', ['list'], av).kind).toBe('none');
  });
  it('space actions need their command to apply', () => {
    const noTask = (c: string) => c !== 'task.rename' && !c.startsWith('task.set_');
    const r = m().feed('space', ['list'], noTask);
    expect(r.kind).toBe('pending');
    if (r.kind !== 'pending') return;
    const keys = nextKeys(r.keys, r.candidates, (c) => c, noTask).map((x) => x.key);
    expect(keys).toContain('t');
    expect(keys).not.toContain('f');
    expect(keys).not.toContain('r');
    expect(keys).not.toContain('m');
  });
});

describe('task pane tab keys', () => {
  it('1 / 2 / 3 are the task tabs in a task pane; 1 / 2 are the PR sub-tabs only on a bare PR page', () => {
    expect(m().feed('1', ['pane'])).toMatchObject({ command: 'tab.transcript' });
    expect(m().feed('2', ['diff', 'pane'])).toMatchObject({ command: 'tab.diff' });
    expect(m().feed('3', ['pane'])).toMatchObject({ command: 'tab.terminal' });
    expect(m().feed('4', ['pane'])).toMatchObject({ command: 'task.tab.pr' });
    expect(m().feed('i', ['terminal', 'pane'])).toMatchObject({ command: 'terminal.focus' });
    expect(m().feed('i', ['pane'])).toMatchObject({ command: 'composer.focus' });
    expect(m().feed('1', ['pr', 'pane'])).toMatchObject({ command: 'pr.tab.overview' });
    expect(m().feed('2', ['pr', 'pane'])).toMatchObject({ command: 'pr.tab.files' });
  });
});

describe('right arrow', () => {
  it('opens the work session on a focused PR page, focuses the pane from the list', () => {
    expect(m().feed('right', ['pr', 'pane'])).toMatchObject({ command: 'pr.openWork' });
    expect(m().feed('right', ['list', 'pr'])).toMatchObject({ command: 'focus.pane' });
    expect(m().feed('right', ['list'])).toMatchObject({ command: 'focus.pane' });
    expect(m().feed('right', ['pane'])).toMatchObject({ kind: 'none' });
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

describe('diff file keys', () => {
  it('space e toggles the file tree and space f finds a file on the diff and PR files tabs; space E stays set effort', () => {
    const k = (key: string, scopes: string[]) => { const x = m(); x.feed('space', scopes); return x.feed(key, scopes); };
    expect(k('e', ['diff', 'pane'])).toMatchObject({ command: 'diff.tree' });
    expect(k('e', ['files', 'pr', 'pane'])).toMatchObject({ command: 'diff.tree' });
    expect(k('f', ['diff', 'pane'])).toMatchObject({ command: 'palette.files' });
    expect(k('f', ['files', 'pr', 'pane'])).toMatchObject({ command: 'palette.files' });
    expect(k('E', ['diff', 'pane'])).toMatchObject({ command: 'task.set_effort' });
    expect(k('t', ['diff', 'pane'])).toMatchObject({ command: 'palette.tasks' });
    expect(k('f', ['list']).kind).toBe('none');
    expect(k('e', ['list']).kind).toBe('none');
  });
  it('g f focuses the tree; - folds a file; ctrl-d / ctrl-u / paging move half a page', () => {
    for (const sc of ['diff', 'files']) {
      const x = m();
      x.feed('g', [sc]);
      expect(x.feed('f', [sc])).toMatchObject({ command: 'diff.tree.focus' });
      expect(m().feed('-', [sc])).toMatchObject({ command: 'diff.toggleFile' });
      expect(m().feed('ctrl-d', [sc])).toMatchObject({ command: 'diff.pageDown' });
      expect(m().feed('ctrl-u', [sc])).toMatchObject({ command: 'diff.pageUp' });
      expect(m().feed('pagedown', [sc])).toMatchObject({ command: 'diff.pageDown' });
    }
    expect(m().feed('-', ['pane']).kind).toBe('none');
    expect(m().feed('ctrl-d', ['pane']).kind).toBe('none');
  });
  it('pageup / pagedown page everywhere; diff, files and tree scopes override', () => {
    for (const sc of [['list'], ['pane'], ['pr', 'pane'], ['repos', 'pane'], []] as string[][]) {
      expect(m().feed('pagedown', sc)).toMatchObject({ command: 'nav.pageDown' });
      expect(m().feed('pageup', sc)).toMatchObject({ command: 'nav.pageUp' });
    }
    expect(m().feed('pagedown', ['diff', 'pane'])).toMatchObject({ command: 'diff.pageDown' });
    expect(m().feed('pageup', ['files', 'pr', 'pane'])).toMatchObject({ command: 'diff.pageUp' });
    expect(m().feed('pagedown', ['tree', 'diff', 'pane'])).toMatchObject({ command: 'tree.pageDown' });
    expect(m().feed('pageup', ['tree', 'files', 'pane'])).toMatchObject({ command: 'tree.pageUp' });
    expect(m().feed('home', ['tree', 'diff'])).toMatchObject({ command: 'tree.top' });
    expect(m().feed('end', ['tree', 'files'])).toMatchObject({ command: 'tree.bottom' });
    expect(m().feed('home', ['pane'])).toMatchObject({ command: 'nav.top' });
    expect(m().feed('end', ['list'])).toMatchObject({ command: 'nav.bottom' });
  });
  it('[f ]f [h ]h step files and hunks', () => {
    const x = m(); x.feed('[', ['diff']);
    expect(x.feed('f', ['diff'])).toMatchObject({ command: 'diff.prevFile' });
    const y = m(); y.feed(']', ['files']);
    expect(y.feed('f', ['files'])).toMatchObject({ command: 'diff.nextFile' });
  });
  it('the focused tree takes j / k / enter / esc', () => {
    const sc = ['tree', 'diff', 'pane'];
    expect(m().feed('j', sc)).toMatchObject({ command: 'tree.next' });
    expect(m().feed('up', sc)).toMatchObject({ command: 'tree.prev' });
    expect(m().feed('enter', sc)).toMatchObject({ command: 'tree.open' });
    expect(m().feed('esc', sc)).toMatchObject({ command: 'tree.cancel' });
    expect(m().feed('j', ['diff', 'pane'])).toMatchObject({ command: 'nav.down' });
  });
  it('ctrl-f opens find everywhere (the command is unavailable off the diff views); n / N / enter step while it is open', () => {
    expect(m().feed('ctrl-f', [])).toMatchObject({ command: 'find.open' });
    const sc = ['find', 'diff', 'pane'];
    expect(m().feed('n', sc)).toMatchObject({ command: 'find.next' });
    expect(m().feed('N', sc)).toMatchObject({ command: 'find.prev' });
    expect(m().feed('enter', sc)).toMatchObject({ command: 'find.next' });
    expect(m().feed('shift-enter', sc)).toMatchObject({ command: 'find.prev' });
    expect(m().feed('esc', sc)).toMatchObject({ command: 'find.close' });
    expect(m().feed('n', ['diff', 'pane'])).toMatchObject({ command: 'task.new' });
  });
  it('normalizeKey maps cmd-f and shift-enter', () => {
    expect(normalizeKey({ key: 'f', metaKey: true })).toBe('ctrl-f');
    expect(normalizeKey({ key: 'Enter', shiftKey: true })).toBe('shift-enter');
  });
});
