import { describe, expect, it } from 'vitest';
import { highlightBlock, loadHighlighter, splitHighlighted } from './highlight';

describe('splitHighlighted', () => {
  it('closes and reopens spans across line breaks', () => {
    const html = 'a <span class="s">"x\ny</span> <span class="o"><span class="i">p\nq</span></span>';
    expect(splitHighlighted(html)).toEqual([
      'a <span class="s">"x</span>',
      '<span class="s">y</span> <span class="o"><span class="i">p</span></span>',
      '<span class="o"><span class="i">q</span></span>',
    ]);
  });
  it('keeps one fragment per line, empty lines included', () => {
    expect(splitHighlighted('a\n\nb')).toEqual(['a', '', 'b']);
  });
});

describe('highlightBlock', () => {
  it('colours every line of a Go raw string', async () => {
    expect(await loadHighlighter('go')).toBe(true);
    const out = highlightBlock('go', ['q := `select *', 'from t', 'where x`', 'n := 1']);
    expect(out).toHaveLength(4);
    expect(out[1]).toContain('hljs-string');
    expect(out[2]).toContain('hljs-string');
    expect(out[3]).not.toContain('hljs-string');
  });
  it('highlights tsx', async () => {
    expect(await loadHighlighter('tsx')).toBe(true);
    const [l] = highlightBlock('tsx', ['const a: number = 1;']);
    expect(l).toContain('hljs-keyword');
  });
});
