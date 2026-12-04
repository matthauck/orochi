// Lazy syntax highlighting via highlight.js core + per-language dynamic imports.
import { escapeHtml } from './format';

type Hljs = typeof import('highlight.js/lib/core').default;

const LOADERS: Record<string, () => Promise<{ default: unknown }>> = {
  rust: () => import('highlight.js/lib/languages/rust'),
  typescript: () => import('highlight.js/lib/languages/typescript'),
  javascript: () => import('highlight.js/lib/languages/javascript'),
  json: () => import('highlight.js/lib/languages/json'),
  python: () => import('highlight.js/lib/languages/python'),
  go: () => import('highlight.js/lib/languages/go'),
  shell: () => import('highlight.js/lib/languages/bash'),
  bash: () => import('highlight.js/lib/languages/bash'),
  markdown: () => import('highlight.js/lib/languages/markdown'),
  toml: () => import('highlight.js/lib/languages/ini'),
  yaml: () => import('highlight.js/lib/languages/yaml'),
  css: () => import('highlight.js/lib/languages/css'),
  html: () => import('highlight.js/lib/languages/xml'),
  svelte: () => import('highlight.js/lib/languages/xml'),
  sql: () => import('highlight.js/lib/languages/sql'),
  // hljs has no tsx/jsx grammar: TypeScript and JavaScript highlight JSX elements themselves.
  tsx: () => import('highlight.js/lib/languages/typescript'),
  jsx: () => import('highlight.js/lib/languages/javascript'),
  scss: () => import('highlight.js/lib/languages/scss'),
  c: () => import('highlight.js/lib/languages/c'),
  cpp: () => import('highlight.js/lib/languages/cpp'),
  java: () => import('highlight.js/lib/languages/java'),
  kotlin: () => import('highlight.js/lib/languages/kotlin'),
  swift: () => import('highlight.js/lib/languages/swift'),
  dockerfile: () => import('highlight.js/lib/languages/dockerfile'),
  makefile: () => import('highlight.js/lib/languages/makefile'),
};

let corePromise: Promise<Hljs> | null = null;
const registered = new Map<string, Promise<string | null>>();

/** Resolves to the hljs language name once registered, or null if unsupported. */
export async function ensureLanguage(lang: string | null): Promise<string | null> {
  if (!lang || !LOADERS[lang]) return null;
  corePromise ??= import('highlight.js/lib/core').then((m) => m.default);
  const hljs = await corePromise;
  let p = registered.get(lang);
  if (!p) {
    p = LOADERS[lang]().then((m) => {
      hljs.registerLanguage(lang, m.default as Parameters<Hljs['registerLanguage']>[1]);
      return lang;
    });
    registered.set(lang, p);
  }
  return p;
}

const cache = new Map<string, string>();

/** Highlight one line. Returns escaped HTML (plain if hljs/language isn't loaded yet). */
export function highlightLine(lang: string | null, text: string): string {
  if (!lang || !corePromise || !registered.has(lang)) return escapeHtml(text);
  const key = lang + '\0' + text;
  const hit = cache.get(key);
  if (hit !== undefined) return hit;
  const hljs = hljsSync;
  if (!hljs) return escapeHtml(text);
  let html: string;
  try {
    html = hljs.highlight(text, { language: lang, ignoreIllegals: true }).value;
  } catch {
    return escapeHtml(text);
  }
  if (cache.size > 5000) cache.clear();
  cache.set(key, html);
  return html;
}

/**
 * Split highlighted HTML at newlines into one self-contained fragment per line: spans open at a
 * line break are closed at its end and reopened on the next line.
 */
export function splitHighlighted(html: string): string[] {
  const out: string[] = [];
  const open: string[] = [];
  let cur = '';
  let last = 0;
  for (const m of html.matchAll(/<span[^>]*>|<\/span>|\n/g)) {
    cur += html.slice(last, m.index);
    last = m.index + m[0].length;
    if (m[0] === '\n') {
      out.push(cur + '</span>'.repeat(open.length));
      cur = open.join('');
    } else if (m[0] === '</span>') {
      open.pop();
      cur += m[0];
    } else {
      open.push(m[0]);
      cur += m[0];
    }
  }
  out.push(cur + html.slice(last));
  return out;
}

/**
 * Highlight consecutive lines of one file together, so constructs spanning lines (block
 * comments, raw and template strings) keep their colour. One HTML fragment per input line;
 * plain escaped text when the language is not loaded yet.
 */
export function highlightBlock(lang: string | null, lines: string[]): string[] {
  const hljs = hljsSync;
  if (!lang || !hljs || !registered.has(lang) || lines.length === 0) return lines.map(escapeHtml);
  const code = lines.join('\n');
  const key = lang + '\0' + code;
  const hit = blockCache.get(key);
  if (hit) return hit;
  let res: string[];
  try {
    res = splitHighlighted(hljs.highlight(code, { language: lang, ignoreIllegals: true }).value);
  } catch {
    return lines.map(escapeHtml);
  }
  if (res.length !== lines.length) return lines.map((l) => highlightLine(lang, l));
  if (blockCache.size > 500) blockCache.clear();
  blockCache.set(key, res);
  return res;
}
const blockCache = new Map<string, string[]>();

let hljsSync: Hljs | null = null;
const readyLangs = new Set<string>();
/** True once `lang` can be highlighted synchronously (lets a remounted file render highlighted on frame one). */
export const highlighterReady = (lang: string | null) => !!lang && readyLangs.has(lang);
export async function loadHighlighter(lang: string | null): Promise<boolean> {
  const l = await ensureLanguage(lang);
  if (!l) return false;
  hljsSync = await corePromise;
  readyLangs.add(l);
  return true;
}
