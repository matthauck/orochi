import { describe, expect, it } from 'vitest';
import { applyLineOp, inOpenFence, isRealCtrl, isTextFieldCtrlKey, lineEnd, lineStart, opForKey, unixWordStart, wordEnd, wordStart } from './lineedit';
import { normalizeKey } from './keymap';

const run = (op: Parameters<typeof applyLineOp>[0], v: string, s: number, e = s, kill = '') => applyLineOp(op, v, s, e, kill);

describe('words', () => {
  it('unix word start is whitespace delimited', () => {
    expect(unixWordStart('foo bar/baz  ', 13)).toBe(4);
    expect(unixWordStart('foo', 3)).toBe(0);
    expect(unixWordStart('  foo', 2)).toBe(0);
  });
  it('alnum word motions', () => {
    expect(wordStart('foo bar/baz', 11)).toBe(8);
    expect(wordStart('foo bar/baz', 8)).toBe(4);
    expect(wordEnd('foo bar/baz', 0)).toBe(3);
    expect(wordEnd('foo bar/baz', 3)).toBe(7);
  });
});

describe('lines', () => {
  const v = 'one\ntwo three\n\nfour';
  it('finds line bounds', () => {
    expect(lineStart(v, 6)).toBe(4);
    expect(lineEnd(v, 6)).toBe(13);
    expect(lineStart(v, 0)).toBe(0);
    expect(lineStart(v, 14)).toBe(14);
    expect(lineEnd(v, 14)).toBe(14);
  });
  it('ctrl-u kills to start of the current line only', () => {
    const r = run('killToStart', v, 9)!;
    expect(r.value).toBe('one\nhree\n\nfour');
    expect(r.killed).toBe('two t');
    expect(r.caret).toBe(4);
  });
  it('ctrl-k kills to end of line; at line end it removes the newline', () => {
    expect(run('killToEnd', v, 7)!.value).toBe('one\ntwo\n\nfour');
    expect(run('killToEnd', v, 7)!.killed).toBe(' three');
    const r = run('killToEnd', v, 3)!;
    expect(r.value).toBe('onetwo three\n\nfour');
    expect(r.killed).toBe('\n');
    expect(run('killToEnd', 'abc', 3)).toBeNull();
  });
  it('ctrl-a / ctrl-e / up / down', () => {
    expect(run('lineStart', v, 9)!.caret).toBe(4);
    expect(run('lineEnd', v, 5)!.caret).toBe(13);
    expect(run('lineUp', v, 9)!.caret).toBe(3);
    expect(run('lineUp', v, 2)).toBeNull();
    expect(run('lineDown', v, 5)!.caret).toBe(14);
    expect(run('lineDown', v, 16)).toBeNull();
  });
});

describe('kill and yank', () => {
  it('ctrl-w deletes the previous word and records it', () => {
    const r = run('wordRubout', 'git commit -m  ', 15)!;
    expect(r.value).toBe('git commit ');
    expect(r.killed).toBe('-m  ');
    expect(r.caret).toBe(11);
  });
  it('ctrl-w with a selection deletes just the selection', () => {
    const r = run('wordRubout', 'hello world', 2, 8)!;
    expect(r.value).toBe('herld');
    expect(r.killed).toBe('llo wo');
  });
  it('ctrl-w at the start does nothing', () => {
    expect(run('wordRubout', 'abc', 0)).toBeNull();
  });
  it('alt-d kills the next word', () => {
    const r = run('killWordForward', 'foo bar baz', 3)!;
    expect(r.value).toBe('foo baz');
    expect(r.killed).toBe(' bar');
  });
  it('ctrl-y inserts the kill buffer at the caret, replacing a selection', () => {
    const r = run('yank', 'ab cd', 2, 2, 'XY')!;
    expect(r.value).toBe('abXY cd');
    expect(r.caret).toBe(4);
    expect(run('yank', 'ab cd', 0, 2, 'Z')!.value).toBe('Z cd');
    expect(run('yank', 'ab', 1, 1, '')).toBeNull();
  });
  it('kill then yank round-trips', () => {
    const k = run('wordRubout', 'one two', 7)!;
    expect(run('yank', k.value, k.caret, k.caret, k.killed)!.value).toBe('one two');
  });
});

describe('char ops', () => {
  it('ctrl-d / ctrl-h', () => {
    expect(run('deleteForward', 'abc', 1)!.value).toBe('ac');
    expect(run('deleteBack', 'abc', 1)!.value).toBe('bc');
    expect(run('deleteForward', 'abc', 3)).toBeNull();
    expect(run('deleteBack', 'abc', 1, 3)!.value).toBe('a');
  });
  it('ctrl-b / ctrl-f with selection collapse to its edges', () => {
    expect(run('charBack', 'abcd', 1, 3)!.caret).toBe(1);
    expect(run('charForward', 'abcd', 1, 3)!.caret).toBe(3);
  });
});

describe('key mapping', () => {
  const ctrl = (key: string) => ({ key, ctrlKey: true });
  it('distinguishes cmd from ctrl', () => {
    expect(isRealCtrl(ctrl('k'))).toBe(true);
    expect(isRealCtrl({ key: 'k', metaKey: true })).toBe(false);
    expect(isTextFieldCtrlKey(ctrl('k'))).toBe(true);
    expect(isTextFieldCtrlKey({ key: 'k', metaKey: true })).toBe(false);
    expect(isTextFieldCtrlKey({ key: 'n', metaKey: true })).toBe(false);
    expect(isTextFieldCtrlKey(ctrl('n'))).toBe(true);
    expect(isTextFieldCtrlKey(ctrl('c'))).toBe(false);
    // normalizeKey still folds both, the binding table is unchanged.
    expect(normalizeKey({ key: 'k', metaKey: true })).toBe(normalizeKey({ key: 'k', ctrlKey: true }));
  });
  it('w/u/k/y everywhere; a/e/b/f/d/h only off mac; p/n only multiline off mac', () => {
    expect(opForKey(ctrl('w'), true, false)).toBe('wordRubout');
    expect(opForKey(ctrl('k'), true, false)).toBe('killToEnd');
    expect(opForKey(ctrl('a'), true, false)).toBeNull();
    expect(opForKey(ctrl('a'), false, false)).toBe('lineStart');
    expect(opForKey(ctrl('n'), false, false)).toBeNull();
    expect(opForKey(ctrl('n'), false, true)).toBe('lineDown');
    expect(opForKey(ctrl('n'), true, true)).toBeNull();
  });
  it('cmd-w / cmd-k never map; alt keys use e.code', () => {
    expect(opForKey({ key: 'w', metaKey: true }, true, false)).toBeNull();
    expect(opForKey({ key: '∫', code: 'KeyB', altKey: true }, true, false)).toBe('wordBack');
    expect(opForKey({ key: 'd', code: 'KeyD', altKey: true }, false, false)).toBe('killWordForward');
    expect(opForKey({ key: 'Backspace', code: 'Backspace', altKey: true }, true, false)).toBeNull();
  });
});

describe('inOpenFence', () => {
  const at = (v: string) => {
    const k = v.indexOf('|');
    return inOpenFence(v.slice(0, k) + v.slice(k + 1), k);
  };
  it('is inside after an opener, also on the opener line itself', () => {
    expect(at('look:\n```ts|')).toBe(true);
    expect(at('```\nlet a = 1;|')).toBe(true);
    expect(at('  ~~~\nx|')).toBe(true);
  });
  it('is outside before, after a close, and with no fence', () => {
    expect(at('plain text|')).toBe(false);
    expect(at('```\ncode\n```|')).toBe(false);
    expect(at('|```\ncode')).toBe(false);
    expect(at('```\na\n```\nb\n```\nc|')).toBe(true);
  });
  it('closes only with the same character and at least the same length', () => {
    expect(at('````\n```\nstill|')).toBe(true);
    expect(at('```\n~~~\nstill|')).toBe(true);
    expect(at('````\n`````\nout|')).toBe(false);
  });
  it('ignores inline code and indented fences', () => {
    expect(at('use ```x``` inline|')).toBe(false);
    expect(at('```js `x`|')).toBe(false);
    expect(at('    ```\ncode|')).toBe(false);
  });
});
