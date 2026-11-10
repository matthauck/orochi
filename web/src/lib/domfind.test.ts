import { beforeEach, describe, expect, it } from 'vitest';
import { collectSegments, indexOfKey, matchKey, matchRange, searchSegments } from './domfind';

const root = (html: string): HTMLElement => {
  document.body.innerHTML = `<div id="r">${html}</div>`;
  return document.getElementById('r')!;
};
const texts = (html: string) => collectSegments(root(html)).segs.map((s) => s.text);

describe('DOM text collection', () => {
  beforeEach(() => {
    document.body.innerHTML = '';
  });

  it('joins inline markup into one run and splits at block elements', () => {
    expect(texts('<p>foo <b>bar</b> baz</p><p>second</p><div>x<div>y</div>z</div>')).toEqual(['foo bar baz', 'second', 'x', 'y', 'z']);
  });
  it('skips script, style, form fields, the find bar, hidden and data-nofind subtrees', () => {
    const t = texts(
      '<p>keep</p><script>var a = 1</script><style>.x{}</style><textarea>typed</textarea><div class="find">bar</div>' +
        '<div hidden>gone</div><div data-nofind>nofind</div><div style="display:none">none<span>deep</span></div>' +
        '<p style="visibility:hidden">invisible</p><p style="user-select:none">gutter</p><p>also keep</p>',
    );
    expect(t).toEqual(['keep', 'also keep']);
  });
  it('honours the size cap', () => {
    const idx = collectSegments(root('<p>aaaaaaaaaa</p><p>bbbbbbbbbb</p><p>cccccccccc</p>'), { maxChars: 15 });
    expect(idx.truncated).toBe(true);
    expect(idx.segs.length).toBeLessThan(3);
  });
});

describe('DOM text search', () => {
  const idx = () => collectSegments(root('<p>Alpha <em>beta</em> alpha</p><pre>BETA gamma\nbeta</pre>'));

  it('is smart-case and finds across inline markup', () => {
    const i = idx();
    expect(searchSegments(i, 'alpha').matches.map((m) => [m.seg, m.start])).toEqual([[0, 0], [0, 11]]);
    expect(searchSegments(i, 'Alpha').matches).toHaveLength(1);
    expect(searchSegments(i, 'alpha beta').matches).toHaveLength(1); // spans the <em> boundary
    expect(searchSegments(i, 'alpha beta alpha beta').matches).toHaveLength(0); // never across blocks
    expect(searchSegments(i, 'a b').matches).toHaveLength(1);
  });
  it('supports regex, reports invalid and backtrack-prone patterns, caps results', () => {
    const i = idx();
    expect(searchSegments(i, 'b.ta', { regex: true }).matches).toHaveLength(3);
    expect(searchSegments(i, '(', { regex: true }).error).toBe(true);
    expect(searchSegments(i, '(a+)+$', { regex: true }).error).toBe(true);
    const capped = searchSegments(i, 'a', { limit: 2 });
    expect(capped.matches).toHaveLength(2);
    expect(capped.capped).toBe(true);
    expect(searchSegments(i, '  ').matches).toEqual([]);
  });
  it('maps matches to DOM ranges, including ones spanning text nodes', () => {
    const i = idx();
    const m = searchSegments(i, 'beta').matches;
    expect(matchRange(i, m[0]!)!.toString()).toBe('beta');
    const span = searchSegments(i, 'a b').matches[0]!;
    const r = matchRange(i, span)!;
    expect(r.toString()).toBe('a b');
    expect(r.startContainer).not.toBe(r.endContainer);
    expect(matchRange(i, m[1]!)!.toString()).toBe('BETA');
    expect(matchRange(i, m[2]!)!.toString()).toBe('beta');
  });
  it('returns null for a match whose text left the document', () => {
    const i = idx();
    const m = searchSegments(i, 'gamma').matches[0]!;
    document.body.innerHTML = '';
    expect(matchRange(i, m)).toBeNull();
  });
  it('re-finds the current match by text node after a rebuild', () => {
    const i = idx();
    const ms = searchSegments(i, 'beta').matches;
    const key = matchKey(i, ms[2]);
    const again = searchSegments(i, 'beta').matches;
    expect(indexOfKey(i, again, key)).toBe(2);
    expect(indexOfKey(i, again, null)).toBe(-1);
  });
});
