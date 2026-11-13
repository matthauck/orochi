import { describe, expect, it } from 'vitest';
import { PASTE_MAX_CHARS, PASTE_MAX_LINES, expandPastes, expandPastesWithSpans, livePastes, nextPasteId, placeholder, shouldCollapse, splitPasted, trimWithSpans, displayParts } from './pastes';

const lines = (n: number) => Array.from({ length: n }, (_, i) => `line ${i}`).join('\n');

describe('pastes', () => {
  it('collapses only large pastes', () => {
    expect(shouldCollapse(lines(PASTE_MAX_LINES + 1))).toBe(false); // N+1 lines = N breaks
    expect(shouldCollapse(lines(PASTE_MAX_LINES + 2))).toBe(true);
    expect(shouldCollapse('x'.repeat(PASTE_MAX_CHARS))).toBe(false);
    expect(shouldCollapse('x'.repeat(PASTE_MAX_CHARS + 1))).toBe(true);
  });
  it('labels like the CLI', () => {
    expect(placeholder(1, 'a\nb\nc')).toBe('[Pasted text #1 +2 lines]');
    expect(placeholder(2, 'one long line')).toBe('[Pasted text #2]');
  });
  it('expands known placeholders and leaves the rest as typed', () => {
    const p = { 1: 'A\nB', 2: 'C' };
    expect(expandPastes('see [Pasted text #1 +1 lines] and [Pasted text #2] and [Pasted text #9]', p)).toBe(
      'see A\nB and C and [Pasted text #9]',
    );
    expect(expandPastes('[Pasted text #1 +1 line]', p)).toBe('[Pasted text #1 +1 line]'); // edited: no match
  });
  it('picks fresh ids and keeps only live pastes', () => {
    expect(nextPasteId('', {})).toBe(1);
    expect(nextPasteId('[Pasted text #4]', { 2: 'x' })).toBe(5);
    expect(livePastes('[Pasted text #2 +3 lines]', { 1: 'a', 2: 'b' })).toEqual({ 2: 'b' });
  });
  it('does not treat $ patterns in pasted text specially', () => {
    expect(expandPastes('[Pasted text #1]', { 1: "a$&b$1c$'" })).toBe("a$&b$1c$'");
  });
});

describe('pasted spans', () => {
  it('records where pastes land, in code points', () => {
    const r = expandPastesWithSpans('é [Pasted text #1 +1 lines] and [Pasted text #2] [Pasted text #7]', { 1: 'a\n😀', 2: 'xyz' });
    expect(r.text).toBe('é a\n😀 and xyz [Pasted text #7]');
    expect(r.spans).toEqual([
      { start: 2, len: 3 },
      { start: 10, len: 3 },
    ]);
  });
  it('splits a message back into typed and pasted parts', () => {
    const { text, spans } = expandPastesWithSpans('log:\n[Pasted text #1 +2 lines]\nwhy?', { 1: 'l1\nl2\n😀3' });
    expect(splitPasted(text, spans)).toEqual([
      { pasted: false, text: 'log:\n' },
      { pasted: true, text: 'l1\nl2\n😀3', lines: 2 },
      { pasted: false, text: '\nwhy?' },
    ]);
    expect(splitPasted('abc', undefined)).toEqual([{ pasted: false, text: 'abc' }]);
    expect(splitPasted('abc', [{ start: 2, len: 5 }])).toEqual([{ pasted: false, text: 'abc' }]);
  });
});

describe('trimWithSpans', () => {
  it('shifts and clips spans to the trimmed text', () => {
    expect(trimWithSpans('  ab\ncd  ', [{ start: 0, len: 5 }, { start: 5, len: 4 }])).toEqual({
      text: 'ab\ncd',
      spans: [
        { start: 0, len: 3 },
        { start: 3, len: 2 },
      ],
    });
    expect(trimWithSpans(' x ', [{ start: 0, len: 1 }])).toEqual({ text: 'x', spans: [] });
  });
});

describe('displayParts', () => {
  it('drops fences and newlines typed around a paste', () => {
    const { text, spans } = expandPastesWithSpans('found:\n```\n[Pasted text #1 +1 lines]\n```', { 1: 'a\nb' });
    expect(displayParts(text, spans)).toEqual([
      { pasted: false, text: 'found:' },
      { pasted: true, text: 'a\nb', lines: 1 },
    ]);
    const r = expandPastesWithSpans('log:\n[Pasted text #1 +1 lines]\nwhy?\n```sh\nls\n```', { 1: 'a\nb' });
    expect(displayParts(r.text, r.spans)).toEqual([
      { pasted: false, text: 'log:' },
      { pasted: true, text: 'a\nb', lines: 1 },
      { pasted: false, text: 'why?\n```sh\nls\n```' },
    ]);
  });
});
