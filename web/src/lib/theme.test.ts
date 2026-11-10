import { describe, expect, it } from 'vitest';
import { loadThemePref, nextThemePref, parseThemePref, resolveTheme, saveThemePref, themeLabel, toggledPref, applyTheme, THEME_KEY } from './theme';

describe('theme preference', () => {
  it('parses unknown values as system', () => {
    expect(parseThemePref('dark')).toBe('dark');
    expect(parseThemePref('light')).toBe('light');
    expect(parseThemePref('system')).toBe('system');
    expect(parseThemePref('blue')).toBe('system');
    expect(parseThemePref(null)).toBe('system');
  });
  it('cycles system -> light -> dark -> system', () => {
    expect(nextThemePref('system')).toBe('light');
    expect(nextThemePref('light')).toBe('dark');
    expect(nextThemePref('dark')).toBe('system');
  });
  it('resolves system from the OS setting', () => {
    expect(resolveTheme('system', true)).toBe('dark');
    expect(resolveTheme('system', false)).toBe('light');
    expect(resolveTheme('light', true)).toBe('light');
    expect(resolveTheme('dark', false)).toBe('dark');
  });
  it('toggles to the opposite of what is showing', () => {
    expect(toggledPref('system', true)).toBe('light');
    expect(toggledPref('system', false)).toBe('dark');
    expect(toggledPref('dark', false)).toBe('light');
    expect(toggledPref('light', true)).toBe('dark');
  });
  it('labels', () => {
    expect(themeLabel('system')).toBe('follow system');
    expect(themeLabel('dark')).toBe('dark');
  });
  it('round-trips through storage and tolerates failures', () => {
    const m = new Map<string, string>();
    const st = { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v) };
    expect(loadThemePref(st)).toBe('system');
    saveThemePref('light', st);
    expect(m.get(THEME_KEY)).toBe('light');
    expect(loadThemePref(st)).toBe('light');
    const bad = { getItem: () => { throw new Error('no'); }, setItem: () => { throw new Error('no'); } };
    expect(loadThemePref(bad)).toBe('system');
    expect(() => saveThemePref('dark', bad)).not.toThrow();
  });
  it('applies data-theme to the document', () => {
    expect(applyTheme('system', true)).toBe('dark');
    expect(document.documentElement.dataset.theme).toBe('dark');
    expect(applyTheme('light', true)).toBe('light');
    expect(document.documentElement.dataset.theme).toBe('light');
    expect(document.documentElement.dataset.themePref).toBe('light');
  });
});
