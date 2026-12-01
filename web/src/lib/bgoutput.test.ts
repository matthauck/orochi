import { describe, expect, it } from 'vitest';
import { applyBgChunk, lastLine, mergeBgTail } from './bgoutput';

const chunk = (offset: number, data: string) => ({ offset, data, output_bytes: offset + new TextEncoder().encode(data).length });

describe('applyBgChunk', () => {
  it('appends, skips repeats, marks gaps', () => {
    let o = applyBgChunk(undefined, chunk(0, 'a\n'));
    o = applyBgChunk(o, chunk(2, 'b\n'));
    expect(applyBgChunk(o, chunk(0, 'a\n'))).toBe(o);
    expect(o).toEqual({ start: 0, bytes: 4, text: 'a\nb\n' });
    o = applyBgChunk(o, chunk(10, 'z'));
    expect(o.text).toBe('a\nb\n\n… 6 bytes omitted …\nz');
    expect(o.bytes).toBe(11);
  });
  it('keeps the newest output past the limit, cut at a line', () => {
    let o = applyBgChunk(undefined, chunk(0, 'line1\n'), 8);
    o = applyBgChunk(o, chunk(6, 'line2\nline3\n'), 8);
    expect(o.text).toBe('line3\n');
    expect(o.start).toBe(12);
    expect(o.bytes).toBe(18);
  });
});

describe('mergeBgTail', () => {
  it('takes the tail when it is as new', () => {
    expect(mergeBgTail(applyBgChunk(undefined, chunk(2, 'b\n')), chunk(0, 'a\nb\n'))).toEqual({ start: 0, bytes: 4, text: 'a\nb\n' });
  });
  it("puts the tail's earlier part before newer live output", () => {
    const live = applyBgChunk(applyBgChunk(undefined, chunk(2, 'é\n')), chunk(5, 'c\n'));
    expect(mergeBgTail(live, chunk(0, 'a\né\n'))).toEqual({ start: 0, bytes: 7, text: 'a\né\nc\n' });
  });
});

describe('lastLine', () => {
  it('is the latest non-blank line, after carriage-return redraws', () => {
    expect(lastLine({ start: 0, bytes: 0, text: 'Compiling a\nprogress 10%\rprogress 90%\n\n' })).toBe('progress 90%');
    expect(lastLine(undefined)).toBe('');
  });
});
