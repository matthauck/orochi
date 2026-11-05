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

/** Tiny safe markdown: fenced code, inline code, bold, links-free. Escapes first, so {@html} is safe. */
export function renderMarkdown(src: string): string {
  const parts = src.split(/```([^\n]*)\n([\s\S]*?)(?:```|$)/g);
  let out = '';
  for (let i = 0; i < parts.length; i += 3) {
    out += inline(parts[i] ?? '');
    if (i + 2 < parts.length) {
      out += `<pre class="code"><code>${escapeHtml(parts[i + 2])}</code></pre>`;
    }
  }
  return out;
}

function inline(text: string): string {
  const blocks = text.split(/\n{2,}/).filter((b) => b.trim());
  return blocks
    .map((b) => {
      const lines = b.split('\n');
      if (lines.every((l) => /^\s*[-*] /.test(l))) {
        return '<ul>' + lines.map((l) => `<li>${span(l.replace(/^\s*[-*] /, ''))}</li>`).join('') + '</ul>';
      }
      const h = /^(#{1,3}) (.*)$/.exec(b);
      if (h && lines.length === 1) return `<p class="h">${span(h[2])}</p>`;
      return `<p>${lines.map(span).join('<br>')}</p>`;
    })
    .join('');
}

function span(s: string): string {
  return escapeHtml(s)
    .replace(/`([^`]+)`/g, '<code>$1</code>')
    .replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
}

/** Permission input for display: the Bash command if present, else pretty JSON. */
export function permText(input: unknown): string {
  if (input && typeof input === 'object' && typeof (input as Record<string, unknown>).command === 'string') {
    return (input as Record<string, string>).command;
  }
  return prettyJson(input);
}
