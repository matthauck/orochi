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
