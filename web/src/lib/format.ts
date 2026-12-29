import { COPY_CODE_BUTTON } from './copycode';
import { emojiImage, emojiImgHtml, emojify } from './emoji';

export function relTime(ts: string | null | undefined, now = Date.now()): string {
  if (!ts) return '';
  const s = Math.max(0, Math.floor((now - Date.parse(ts)) / 1000));
  if (s < 10) return 'now';
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 48) return `${h}h`;
  return `${Math.floor(h / 24)}d`;
}

export function clockTime(ts: string): string {
  const d = new Date(ts);
  return d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
}

/** One-line summary of a tool input (command / file path / pattern ...). */
export function summarizeInput(name: string, input: unknown): string {
  if (input && typeof input === 'object') {
    const o = input as Record<string, unknown>;
    const str = (k: string) => (typeof o[k] === 'string' ? String(o[k]).split('\n')[0] : undefined);
    const special = toolSummary(name, o, str);
    if (special !== undefined) return special;
    for (const k of ['command', 'file_path', 'notebook_path', 'filePath', 'path', 'pattern', 'url', 'query', 'description', 'skill', 'subject']) {
      if (typeof o[k] === 'string') return String(o[k]).split('\n')[0];
    }
  }
  const s = JSON.stringify(input) ?? '';
  return s.length > 100 ? s.slice(0, 100) + '…' : s;
}

/** Tool name as shown on a transcript card: orochi's own MCP tools without the `mcp__orochi__` prefix. */
export const toolLabel = (name: string) => (name.startsWith('mcp__orochi__') ? name.slice('mcp__orochi__'.length) : name);

/** Summaries for Claude Code's built-in tools whose input has no single obvious field. */
function toolSummary(name: string, o: Record<string, unknown>, str: (k: string) => string | undefined): string | undefined {
  switch (name) {
    case 'Edit': {
      // Codex's fileChange: every changed file, not just the first.
      if (!Array.isArray(o.changes) || o.changes.length < 2) return undefined;
      const first = str('file_path') ?? '';
      return `${first} +${o.changes.length - 1} more file${o.changes.length === 2 ? '' : 's'}`;
    }
    case 'mcp__orochi__todo_write':
    case 'TodoWrite': {
      const todos = Array.isArray(o.todos) ? (o.todos as Array<Record<string, unknown>>) : [];
      const done = todos.filter((t) => t?.status === 'completed').length;
      const now = todos.find((t) => t?.status === 'in_progress');
      const label = now && typeof (now.activeForm ?? now.content) === 'string' ? String(now.activeForm ?? now.content) : '';
      return [`${done}/${todos.length} done`, label].filter(Boolean).join(' · ');
    }
    case 'TaskCreate':
      return str('subject') ?? '';
    case 'TaskUpdate': {
      const id = o.taskId != null ? `#${String(o.taskId)}` : '';
      return [id, str('status')?.replace('_', ' '), str('subject')].filter(Boolean).join(' ');
    }
    case 'TaskGet':
      return o.taskId != null ? `#${String(o.taskId)}` : '';
    case 'TaskList':
      return '';
    case 'TaskStop':
      return str('task_id') ?? (o.task_id != null ? String(o.task_id) : '');
    case 'Skill':
      return [str('skill'), str('args')].filter(Boolean).join(' ');
    case 'ExitPlanMode':
      return str('plan')?.replace(/^#+\s*/, '') ?? 'plan ready';
    case 'EnterPlanMode':
      return 'planning first';
    case 'LSP':
      return [str('operation'), str('filePath')?.split('/').pop(), o.line != null ? `:${String(o.line)}` : ''].filter(Boolean).join(' ');
    case 'ToolSearch':
      return str('query') ?? '';
    case 'Monitor':
      return str('description') ?? str('command') ?? '';
    case 'ScheduleWakeup':
      return [typeof o.delaySeconds === 'number' ? `in ${Math.round(o.delaySeconds / 60)} min` : '', str('reason')].filter(Boolean).join(' · ');
    case 'ReadMcpResourceTool':
      return [str('server'), str('uri')].filter(Boolean).join(' ');
    case 'ListMcpResourcesTool':
      return str('server') ?? '';
    case 'WebSearch':
      return str('query') ?? '';
    default:
      return undefined;
  }
}

export function prettyJson(v: unknown): string {
  try {
    return JSON.stringify(v, null, 2);
  } catch {
    return String(v);
  }
}

export function escapeHtml(s: string): string {
  return s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
}

/**
 * Small, safe markdown for PR bodies, reviews and comments: headings, quotes, rules, bullet /
 * numbered / task lists, simple tables, fenced code, inline code, bold, italic, strikethrough,
 * links and bare URLs. Everything is escaped first and only http(s) and file:/// links become anchors; images
 * and raw HTML are never rendered (PR text is untrusted). Closed HTML comments (PR templates) are
 * dropped outside code; an unclosed `<!--` stays as text, or it would hide the rest of the message.
 */
export function renderMarkdown(src: string): string {
  // Leading tabs count as four spaces, so tab-indented list items nest like space-indented ones.
  const lines = src.split('\n').map((l) => l.replace(/^[ \t]+/, (ws) => ws.replace(/\t/g, '    ')));
  // Strip comments from the prose only, a run of lines at a time, so code keeps its `<!--`.
  const kept: string[] = [];
  let prose: string[] = [];
  const flushProse = () => {
    if (prose.length) kept.push(...dropComments(prose.join('\n')).split('\n'));
    prose = [];
  };
  for (let i = 0; i < lines.length; ) {
    const end = fenceEnd(lines, i);
    if (end === undefined) { prose.push(lines[i++]); continue; }
    flushProse();
    kept.push(...lines.slice(i, end));
    i = end;
  }
  flushProse();
  return blocks(kept);
}

const FENCE = /^(\s*)(`{3,}|~{3,})(.*)$/;

/**
 * If `lines[i]` opens a code fence, the index of its closing fence (`lines.length` if it is never
 * closed: the code runs to the end).
 */
function fenceClose(lines: string[], i: number): number | undefined {
  const f = FENCE.exec(lines[i]);
  if (!f || (f[2][0] === '`' && f[3].includes('`'))) return undefined;
  const close = new RegExp(`^\\s*${f[2][0]}{${f[2].length},}\\s*$`);
  let j = i + 1;
  while (j < lines.length && !close.test(lines[j])) j++;
  return j;
}

/** If `lines[i]` opens a code fence, the index just past the whole fenced block. */
function fenceEnd(lines: string[], i: number): number | undefined {
  const c = fenceClose(lines, i);
  return c === undefined ? undefined : Math.min(c + 1, lines.length);
}

const MARKER = /^(\s*)([-*+]|\d{1,9}[.)])(\s+|$)/;
const indentOf = (l: string) => l.length - l.trimStart().length;

/** Remove closed `<!-- … -->` comments from prose, leaving inline code spans as they are. */
function dropComments(text: string): string {
  return text.replace(/(`+)[^`][\s\S]*?\1|<!--[\s\S]*?-->/g, (m) => (m.startsWith('`') ? m : ''));
}

const isTableSep =(l: string) => /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/.test(l);
const cells = (l: string) => l.trim().replace(/^\||\|$/g, '').split('|').map((c) => c.trim());

/** A line that starts a block of its own (so it is never a lazy continuation of a list item). */
const startsBlock = (l: string) => MARKER.test(l) || FENCE.test(l) || isHr(l) || /^\s{0,3}(#{1,6}\s|>)/.test(l);

const isHr = (l: string) => /^\s{0,3}([-*_])(\s*\1){2,}\s*$/.test(l);

/**
 * `tight` renders paragraphs without `<p>` (the items of a list with no blank lines in it), so
 * a tight list stays compact while a loose one gets paragraph spacing.
 */
function blocks(lines: string[], tight = false): string {
  let out = '';
  let para: string[] = [];
  const flush = () => {
    if (para.length) {
      const text = para.map(span).join('<br>');
      out += tight ? text : `<p>${text}</p>`;
    }
    para = [];
  };
  for (let i = 0; i < lines.length; ) {
    const l = lines[i];
    if (!l.trim()) { flush(); i++; continue; }
    const fc = indentOf(l) <= 3 ? fenceClose(lines, i) : undefined;
    if (fc !== undefined) {
      flush();
      const pad = indentOf(l);
      const code = lines.slice(i + 1, fc).map((c) => c.slice(Math.min(pad, indentOf(c))));
      out += `<div class="codeblock"><pre class="code"><code>${escapeHtml(code.map((c) => c + '\n').join(''))}</code></pre>${COPY_CODE_BUTTON}</div>`;
      i = fc + 1;
      continue;
    }
    const h = /^\s{0,3}(#{1,6})\s+(.*?)\s*#*\s*$/.exec(l);
    if (h) { flush(); out += `<p class="h h${h[1].length}">${span(h[2])}</p>`; i++; continue; }
    if (isHr(l)) { flush(); out += '<hr>'; i++; continue; }
    if (/^\s{0,3}>/.test(l)) {
      flush();
      const q: string[] = [];
      while (i < lines.length && /^\s{0,3}>/.test(lines[i])) q.push(lines[i++].replace(/^\s{0,3}>\s?/, ''));
      out += `<blockquote>${blocks(q)}</blockquote>`;
      continue;
    }
    if (MARKER.test(l)) {
      flush();
      const [html, next] = list(lines, i);
      out += html;
      i = next;
      continue;
    }
    if (l.includes('|') && i + 1 < lines.length && isTableSep(lines[i + 1])) {
      flush();
      const head = cells(l);
      i += 2;
      const rows: string[][] = [];
      while (i < lines.length && lines[i].includes('|') && lines[i].trim()) rows.push(cells(lines[i++]));
      out += `<table><thead><tr>${head.map((c) => `<th>${span(c)}</th>`).join('')}</tr></thead><tbody>${rows
        .map((r) => `<tr>${r.map((c) => `<td>${span(c)}</td>`).join('')}</tr>`)
        .join('')}</tbody></table>`;
      continue;
    }
    para.push(l);
    i++;
  }
  flush();
  return out;
}

/**
 * The list starting at `lines[i]` (a marker line) as HTML, and the index just past it. An item
 * runs on over lines indented past its marker (more text, nested lists, code blocks), blank lines
 * followed by such lines, and unindented text right after its own text (lazy continuation). A
 * marker at the list's indent with the same kind (bullet / number) starts the next item; a blank
 * line between items makes the list loose. Ordered lists keep their first number.
 */
function list(lines: string[], i: number): [string, number] {
  const first = MARKER.exec(lines[i]);
  if (!first) return ['', i + 1];
  const base = first[1].length;
  const ordered = /\d/.test(first[2]);
  const start = ordered ? parseInt(first[2], 10) : 1;
  const sibling = (l: string) => {
    const m = MARKER.exec(l);
    return !!m && m[1].length <= base + 1 && /\d/.test(m[2]) === ordered && !isHr(l);
  };
  const items: string[][] = [];
  let loose = false;
  while (i < lines.length && sibling(lines[i])) {
    const m = MARKER.exec(lines[i]);
    if (!m) break;
    // Where the item's content starts; a nested line is indented at least this far (or near it).
    const pad = m[1].length + m[2].length + (m[3].length >= 1 && m[3].length <= 4 ? m[3].length : 1);
    const inner = Math.min(pad, base + 2);
    const dedent = (l: string) => l.slice(Math.min(indentOf(l), pad));
    const body = [lines[i].slice(m[0].length)];
    let text = body[0].trim() !== '';
    i++;
    while (i < lines.length) {
      const l = lines[i];
      if (!l.trim()) {
        let j = i;
        while (j < lines.length && !lines[j].trim()) j++;
        if (j < lines.length && sibling(lines[j])) { loose = true; i = j; break; }
        if (j >= lines.length || indentOf(lines[j]) < inner) break;
        loose = true;
        body.push(...lines.slice(i, j).map(() => ''));
        i = j;
        text = false;
        continue;
      }
      if (sibling(l)) break;
      if (indentOf(l) >= inner) {
        const fe = fenceEnd(lines, i);
        const end = fe ?? i + 1;
        body.push(...lines.slice(i, end).map(dedent));
        text = fe === undefined;
        i = end;
        continue;
      }
      if (text && !startsBlock(l)) { body.push(l.trimStart()); i++; continue; }
      break;
    }
    items.push(body);
  }
  const lis = items.map((body) => {
    const t = /^\[([ xX])\]\s+/.exec(body[0]);
    if (!t) return `<li>${blocks(body, !loose)}</li>`;
    const rest = [body[0].slice(t[0].length), ...body.slice(1)];
    return `<li class="task"><input type="checkbox" disabled${t[1] === ' ' ? '' : ' checked'}> ${blocks(rest, !loose)}</li>`;
  });
  const tag = ordered ? 'ol' : 'ul';
  return [`<${tag}${start !== 1 ? ` start="${start}"` : ''}>${lis.join('')}</${tag}>`, i];
}

/**
 * Link targets the UI will render: web pages, and `file:///` (browsers refuse to open those from
 * the page; the Mac app asks before opening one). Never `javascript:`, `data:` and the like.
 */
export const safeUrl = (u: string) => /^(https?:\/\/|file:\/\/\/)[^\s"'<>]+$/i.test(u);

/** `u` if it is a [`safeUrl`], else `undefined` (for `href={...}` on forge-supplied URLs). */
export const safeHref = (u: string | null | undefined): string | undefined => (u && safeUrl(u) ? u : undefined);

function span(s: string): string {
  const held: string[] = [];
  const hold = (html: string) => `\u0000${held.push(html) - 1}\u0000`;
  const anchor = (url: string, text: string) =>
    hold(`<a href="${escapeHtml(url)}" target="_blank" rel="noopener noreferrer nofollow">${escapeHtml(text)}</a>`);
  let t = s.replace(/`([^`]+)`/g, (_, c: string) => hold(`<code>${escapeHtml(c)}</code>`));
  // Images and links are matched on the raw text; unsafe schemes fall through as plain (escaped) text.
  t = t.replace(/!?\[([^\]]*)\]\(([^)\s]+)\)/g, (m: string, text: string, url: string) =>
    safeUrl(url) ? anchor(url, m.startsWith('!') ? `[image: ${text || url}]` : text || url) : m,
  );
  t = t.replace(/(^|[\s(])(https?:\/\/[^\s<>()"']+[^\s<>()"'.,;:!?])/g, (_, pre: string, url: string) => pre + anchor(url, url));
  // Slack-style `:shortcode:` emoji (code spans and links are already held out).
  t = t.replace(/:([a-z0-9_+-]+):/gi, (m: string, name: string) => {
    const img = emojiImage(name);
    return img ? hold(emojiImgHtml(img, name.toLowerCase())) : m;
  });
  t = escapeHtml(emojify(t))
    .replace(/\*\*([^*]+)\*\*|__([^_]+)__/g, (_, a?: string, b?: string) => `<strong>${a ?? b}</strong>`)
    .replace(/(^|[^*\w])\*([^*\s][^*]*)\*(?!\w)/g, '$1<em>$2</em>')
    .replace(/(^|[^_\w])_([^_\s][^_]*)_(?!\w)/g, '$1<em>$2</em>')
    .replace(/~~([^~]+)~~/g, '<del>$1</del>');
  return t.replace(/\u0000(\d+)\u0000/g, (_, n: string) => held[Number(n)] ?? '');
}

/** Permission input for display: the Bash command if present, else pretty JSON. */
export function permText(input: unknown): string {
  if (input && typeof input === 'object' && typeof (input as Record<string, unknown>).command === 'string') {
    return (input as Record<string, string>).command;
  }
  return prettyJson(input);
}
