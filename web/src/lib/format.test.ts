import { describe, expect, it } from 'vitest';
import { COPY_CODE_BUTTON } from './copycode';
import { relTime, renderMarkdown, safeHref, summarizeInput, toolLabel } from './format';

describe('renderMarkdown', () => {
  it('renders headings, lists, task lists, quotes and rules', () => {
    const html = renderMarkdown('# Title\n\n- one\n- [x] done\n- [ ] todo\n\n1. first\n2. second\n\n> quoted **bold**\n\n---');
    expect(html).toContain('<p class="h h1">Title</p>');
    expect(html).toContain('<ul><li>one</li>');
    expect(html).toContain('<input type="checkbox" disabled checked>');
    expect(html).toContain('<input type="checkbox" disabled> todo');
    expect(html).toContain('<ol><li>first</li><li>second</li></ol>');
    expect(html).toContain('<blockquote><p>quoted <strong>bold</strong></p></blockquote>');
    expect(html).toContain('<hr>');
  });

  it('renders inline code, emphasis, strikethrough and fenced blocks', () => {
    const html = renderMarkdown('use `a*b*c` and *it* ~~old~~ __bold__\n\n```rust\nlet x = <T>;\n```');
    expect(html).toContain('<code>a*b*c</code>');
    expect(html).toContain('<em>it</em>');
    expect(html).toContain('<del>old</del>');
    expect(html).toContain('<strong>bold</strong>');
    expect(html).toContain('<pre class="code"><code>let x = &lt;T&gt;;\n</code></pre>');
  });

  it('nests indented bullets under a numbered item instead of numbering them', () => {
    const src = '**My proposal**\n\n1. **A** stops\n   - first point\n   - second point\n\n2. **B** next\n   - third point\n   - fourth\n     point';
    expect(renderMarkdown(src)).toBe(
      '<p><strong>My proposal</strong></p><ol>' +
        '<li><p><strong>A</strong> stops</p><ul><li>first point</li><li>second point</li></ul></li>' +
        '<li><p><strong>B</strong> next</p><ul><li>third point</li><li>fourth<br>point</li></ul></li></ol>',
    );
  });

  it('keeps code blocks and later paragraphs inside list items', () => {
    const html = renderMarkdown('1. run\n   ```sh\n   make <x>\n   ```\n2. then\n\n   more about it\n3. done\n\nafter');
    expect(html).toBe(
      '<ol><li><p>run</p><div class="codeblock"><pre class="code"><code>make &lt;x&gt;\n</code></pre>' + COPY_CODE_BUTTON + '</div></li>' +
        '<li><p>then</p><p>more about it</p></li><li><p>done</p></li></ol><p>after</p>',
    );
  });

  it('keeps the first number of an ordered list and splits on a change of marker kind', () => {
    expect(renderMarkdown('4. four\n5. five')).toBe('<ol start="4"><li>four</li><li>five</li></ol>');
    expect(renderMarkdown('1. one\n- dot')).toBe('<ol><li>one</li></ol><ul><li>dot</li></ul>');
    expect(renderMarkdown('- a\nlazy line\n\nnext para')).toBe('<ul><li>a<br>lazy line</li></ul><p>next para</p>');
    expect(renderMarkdown('- a\n* * *\n- b')).toBe('<ul><li>a</li></ul><hr><ul><li>b</li></ul>');
  });

  it('handles fences with tildes, longer openers and no closer', () => {
    expect(renderMarkdown('~~~\n```\n~~~\nx')).toBe('<div class="codeblock"><pre class="code"><code>```\n</code></pre>' + COPY_CODE_BUTTON + '</div><p>x</p>');
    expect(renderMarkdown('```\nopen to the end\n~~~')).toBe('<div class="codeblock"><pre class="code"><code>open to the end\n~~~\n</code></pre>' + COPY_CODE_BUTTON + '</div>');
  });

  it('links only http(s) and escapes everything else', () => {
    const html = renderMarkdown('[ok](https://example.com/a?b=1&c=2) [bad](javascript:alert(1)) see https://x.dev/y.');
    expect(html).toContain('<a href="https://example.com/a?b=1&amp;c=2" target="_blank" rel="noopener noreferrer nofollow">ok</a>');
    expect(html).not.toContain('href="javascript');
    expect(html).toContain('[bad](javascript:alert(1))');
    expect(html).toContain('<a href="https://x.dev/y" ');
  });

  it('links file:/// (the Mac app asks first) but no other scheme', () => {
    const html = renderMarkdown('[f](file:///tmp/a.txt) [v](vbscript:x) [d](data:text/html,x)');
    expect(html).toContain('<a href="file:///tmp/a.txt" ');
    expect(html).not.toContain('href="vbscript');
    expect(html).not.toContain('href="data');
  });

  it('safeHref keeps web and file URLs only', () => {
    expect(safeHref('https://ci.example/run/1')).toBe('https://ci.example/run/1');
    expect(safeHref('file:///tmp/x')).toBe('file:///tmp/x');
    expect(safeHref('javascript:alert(1)')).toBeUndefined();
    expect(safeHref('')).toBeUndefined();
    expect(safeHref(null)).toBeUndefined();
  });

  it('never renders raw html or images', () => {
    const html = renderMarkdown('<script>alert(1)</script> <img src=x onerror=alert(1)> ![pic](https://e.com/p.png)');
    expect(html).not.toContain('<script');
    expect(html).not.toContain('<img');
    expect(html).toContain('&lt;script&gt;');
    expect(html).toContain('[image: pic]');
  });

  it('drops closed html comments from PR templates', () => {
    expect(renderMarkdown('hello <!-- fill me in\nplease --> world')).toBe('<p>hello  world</p>');
  });

  it('keeps the text after an unclosed html comment', () => {
    expect(renderMarkdown('a\n\n<!-- never closed\n\nb')).toBe('<p>a</p><p>&lt;!-- never closed</p><p>b</p>');
  });

  it('keeps html comment markers inside code', () => {
    const inline = renderMarkdown('strips an `<!--` up to the end\n\n1. next');
    expect(inline).toContain('<code>&lt;!--</code>');
    expect(inline).toContain('next');
    expect(renderMarkdown('use `<!-- x -->` here')).toContain('<code>&lt;!-- x --&gt;</code>');
    expect(renderMarkdown('```html\n<!-- keep\n```\nafter')).toContain('&lt;!-- keep');
  });

  it('renders simple tables', () => {
    const html = renderMarkdown('| a | b |\n|---|:-:|\n| 1 | `2` |');
    expect(html).toContain('<th>a</th><th>b</th>');
    expect(html).toContain('<td>1</td><td><code>2</code></td>');
  });
});

describe('relTime', () => {
  it('buckets', () => {
    const now = Date.parse('2026-11-05T12:00:00Z');
    expect(relTime('2026-11-05T11:59:55Z', now)).toBe('now');
    expect(relTime('2026-11-05T11:30:00Z', now)).toBe('30m');
    expect(relTime('2026-11-03T12:00:00Z', now)).toBe('2d');
  });
});

describe('summarizeInput for built-in tools', () => {
  it('summarizes task-list and other built-in tools without raw JSON', async () => {
    const { summarizeInput } = await import('./format');
    expect(
      summarizeInput('TodoWrite', {
        todos: [
          { content: 'A', status: 'completed' },
          { content: 'B', status: 'in_progress', activeForm: 'Doing B' },
          { content: 'C', status: 'pending' },
        ],
      }),
    ).toBe('1/3 done · Doing B');
    expect(summarizeInput('TaskCreate', { subject: 'Write parser', description: 'x' })).toBe('Write parser');
    expect(summarizeInput('TaskUpdate', { taskId: '2', status: 'in_progress' })).toBe('#2 in progress');
    expect(summarizeInput('TaskList', {})).toBe('');
    expect(summarizeInput('Skill', { skill: 'pdf', args: 'extract tables' })).toBe('pdf extract tables');
    expect(summarizeInput('ExitPlanMode', { plan: '# Fix the race\n\n1. ...' })).toBe('Fix the race');
    expect(summarizeInput('Edit', { file_path: '/a', changes: [{ path: '/a' }, { path: '/b' }, { path: '/c' }] })).toBe('/a +2 more files');
    expect(summarizeInput('Edit', { file_path: '/a', changes: [{ path: '/a' }] })).toBe('/a');
    expect(summarizeInput('NotebookEdit', { notebook_path: '/n.ipynb', new_source: 'x' })).toBe('/n.ipynb');
    expect(summarizeInput('LSP', { operation: 'goToDefinition', filePath: '/a/b.rs', line: 3 })).toBe('goToDefinition b.rs :3');
    expect(summarizeInput('Bash', { command: 'ls\npwd' })).toBe('ls');
  });
});

describe('toolLabel', () => {
  it("drops the prefix of orochi's own MCP tools only", () => {
    expect(toolLabel('mcp__orochi__todo_write')).toBe('todo_write');
    expect(toolLabel('mcp__github__get_pr')).toBe('mcp__github__get_pr');
    expect(toolLabel('Read')).toBe('Read');
  });
});
