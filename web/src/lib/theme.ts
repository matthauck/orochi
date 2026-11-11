// Light / dark / system preference. The resolved theme ('light' | 'dark') is written to
// <html data-theme>; the stored preference may also be 'system', which follows prefers-color-scheme.
// index.html carries a tiny inline copy of `resolveTheme` so the first paint is already right.

export type ThemePref = 'system' | 'light' | 'dark';
export type Theme = 'light' | 'dark';

export const THEME_KEY = 'orochi.theme';
const ORDER: ThemePref[] = ['system', 'light', 'dark'];

export function parseThemePref(v: unknown): ThemePref {
  return v === 'light' || v === 'dark' || v === 'system' ? v : 'system';
}

/** system -> light -> dark -> system. */
export function nextThemePref(p: ThemePref): ThemePref {
  return ORDER[(ORDER.indexOf(p) + 1) % ORDER.length];
}

export function resolveTheme(p: ThemePref, systemDark: boolean): Theme {
  return p === 'system' ? (systemDark ? 'dark' : 'light') : p;
}

/** Flip between the two concrete themes (what the user sees now becomes the other one). */
export function toggledPref(p: ThemePref, systemDark: boolean): ThemePref {
  return resolveTheme(p, systemDark) === 'dark' ? 'light' : 'dark';
}

export function themeLabel(p: ThemePref): string {
  return p === 'system' ? 'follow system' : p;
}

export function loadThemePref(storage?: Pick<Storage, 'getItem'> | null): ThemePref {
  try {
    const s = storage === undefined ? localStorage : storage;
    return parseThemePref(s?.getItem(THEME_KEY));
  } catch {
    return 'system';
  }
}

export function saveThemePref(p: ThemePref, storage?: Pick<Storage, 'setItem'> | null) {
  try {
    const s = storage === undefined ? localStorage : storage;
    s?.setItem(THEME_KEY, p);
  } catch { /* storage unavailable */ }
}

export function systemPrefersDark(): boolean {
  try { return window.matchMedia('(prefers-color-scheme: dark)').matches; } catch { return true; }
}

/** Colour of the browser chrome (<meta name="theme-color">) per theme: the top bar surface. */
export const THEME_COLOR: Record<Theme, string> = { dark: '#21252b', light: '#f0f0f1' };

export function applyTheme(p: ThemePref, systemDark = systemPrefersDark()): Theme {
  const t = resolveTheme(p, systemDark);
  if (typeof document !== 'undefined') {
    const root = document.documentElement;
    root.dataset.theme = t;
    root.dataset.themePref = p;
    document.querySelector('meta[name="theme-color"]')?.setAttribute('content', THEME_COLOR[t]);
  }
  return t;
}
