// Reactive theme preference (see theme.ts). `initTheme` runs once at startup.
import { applyTheme, loadThemePref, nextThemePref, saveThemePref, systemPrefersDark, themeLabel, toggledPref, type ThemePref } from './theme';

export const themeState = $state<{ pref: ThemePref }>({ pref: loadThemePref() });

export function setTheme(p: ThemePref) {
  themeState.pref = p;
  saveThemePref(p);
  applyTheme(p);
}
export const cycleTheme = () => setTheme(nextThemePref(themeState.pref));
export const toggleTheme = () => setTheme(toggledPref(themeState.pref, systemPrefersDark()));
export const themeTooltip = () => `Theme: ${themeLabel(themeState.pref)} (click to change)`;

export function initTheme() {
  applyTheme(themeState.pref);
  try {
    // 'system' follows the OS live; an explicit choice ignores it.
    window.matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => {
      if (themeState.pref === 'system') applyTheme('system');
    });
  } catch { /* no matchMedia */ }
}
