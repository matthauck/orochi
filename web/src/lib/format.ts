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
    for (const k of ['command', 'file_path', 'path', 'pattern', 'url', 'query', 'description']) {
      if (typeof o[k] === 'string') return String(o[k]).split('\n')[0];
    }
  }
  const s = JSON.stringify(input) ?? '';
  return s.length > 100 ? s.slice(0, 100) + '…' : s;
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
 * and raw HTML are never rendered (PR text is untrusted). HTML comments (PR templates) are dropped.
 */
export function renderMarkdown(src: string): string {
  const parts = src.replace(/<!--[\s\S]*?(?:-->|$)/g, '').split(/```([^\n]*)\n([\s\S]*?)(?:```|$)/g);
  let out = '';
  for (let i = 0; i < parts.length; i += 3) {
    out += blocks(parts[i] ?? '');
    if (i + 2 < parts.length) {
      out += `<pre class="code"><code>${escapeHtml(parts[i + 2])}</code></pre>`;
    }
  }
  return out;
}

const isTableSep = (l: string) => /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/.test(l);
const cells = (l: string) => l.trim().replace(/^\||\|$/g, '').split('|').map((c) => c.trim());

function blocks(text: string): string {
  const lines = text.split('\n');
  let out = '';
  let para: string[] = [];
  const flush = () => {
    if (para.length) out += `<p>${para.map(span).join('<br>')}</p>`;
    para = [];
  };
  for (let i = 0; i < lines.length; ) {
    const l = lines[i];
    if (!l.trim()) { flush(); i++; continue; }
    const h = /^\s{0,3}(#{1,6})\s+(.*?)\s*#*\s*$/.exec(l);
    if (h) { flush(); out += `<p class="h h${h[1].length}">${span(h[2])}</p>`; i++; continue; }
    if (/^\s{0,3}([-*_])(\s*\1){2,}\s*$/.test(l)) { flush(); out += '<hr>'; i++; continue; }
    if (/^\s{0,3}>/.test(l)) {
      flush();
      const q: string[] = [];
      while (i < lines.length && /^\s{0,3}>/.test(lines[i])) q.push(lines[i++].replace(/^\s{0,3}>\s?/, ''));
      out += `<blockquote>${blocks(q.join('\n'))}</blockquote>`;
      continue;
    }
    if (/^\s*([-*+]|\d+[.)])\s+/.test(l)) {
      flush();
      const ordered = /^\s*\d/.test(l);
      const items: string[] = [];
      while (i < lines.length && /^\s*([-*+]|\d+[.)])\s+/.test(lines[i])) {
        const body = lines[i++].replace(/^\s*([-*+]|\d+[.)])\s+/, '');
        const t = /^\[([ xX])\]\s+(.*)$/.exec(body);
        items.push(t
          ? `<li class="task"><input type="checkbox" disabled${t[1] === ' ' ? '' : ' checked'}> ${span(t[2])}</li>`
          : `<li>${span(body)}</li>`);
      }
      out += `<${ordered ? 'ol' : 'ul'}>${items.join('')}</${ordered ? 'ol' : 'ul'}>`;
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
  t = escapeHtml(t)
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
