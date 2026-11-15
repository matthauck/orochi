import { describe, expect, it } from 'vitest';
import { lastNotifyText, notifyTag, readEnabled, safeRoute, shouldShow, skipReason, STORAGE_KEY, support, writeEnabled } from './desktopNotify';

function mem() {
  const m = new Map<string, string>();
  return {
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => void m.set(k, v),
    removeItem: (k: string) => void m.delete(k),
  };
}

describe('desktop notification helpers', () => {
  it('toggle is off by default and round-trips', () => {
    const s = mem();
    expect(readEnabled(s)).toBe(false);
    writeEnabled(true, s);
    expect(s.getItem(STORAGE_KEY)).toBe('1');
    expect(readEnabled(s)).toBe(true);
    writeEnabled(false, s);
    expect(readEnabled(s)).toBe(false);
  });

  it('survives throwing or missing storage', () => {
    const bad = {
      getItem: () => { throw new Error('blocked'); },
      setItem: () => { throw new Error('blocked'); },
      removeItem: () => { throw new Error('blocked'); },
    };
    expect(readEnabled(bad)).toBe(false);
    expect(() => writeEnabled(true, bad)).not.toThrow();
    expect(readEnabled(null)).toBe(false);
  });

  it('tag combines kind and route', () => {
    expect(notifyTag('permission', '#/task/T1')).toBe('orochi:permission:#/task/T1');
  });

  it('shows only when enabled, granted and the app is hidden or unfocused', () => {
    const base = { enabled: true, permission: 'granted' as const, visibility: 'hidden', hasFocus: false };
    expect(shouldShow(base)).toBe(true);
    expect(shouldShow({ ...base, visibility: 'visible', hasFocus: false })).toBe(true);
    expect(shouldShow({ ...base, visibility: 'hidden', hasFocus: true })).toBe(true);
    expect(shouldShow({ ...base, visibility: 'visible', hasFocus: true })).toBe(false);
    // Focused: only the item on screen is skipped; anything else still notifies.
    const focused = { ...base, visibility: 'visible', hasFocus: true };
    expect(shouldShow({ ...focused, route: '#/task/A', current: '#/task/A' })).toBe(false);
    expect(shouldShow({ ...focused, route: '#/task/B', current: '#/task/A' })).toBe(true);
    expect(shouldShow({ ...focused, route: '#/inbox', current: '' })).toBe(true);
    expect(skipReason({ ...base, enabled: false })).toBe('notifications are off in this window');
    expect(skipReason({ ...base, permission: 'default' })).toBe('no permission (default)');
    expect(skipReason({ ...focused, route: '#/task/A', current: '#/task/A' })).toBe('it was about what this window shows');
    expect(lastNotifyText(null)).toContain('No notification');
    expect(lastNotifyText({ at: 0, title: 'T', skipped: 'no permission (default)' })).toMatch(/"T" skipped: no permission \(default\)\.$/);
    expect(lastNotifyText({ at: 0, title: 'T', skipped: null })).toMatch(/"T" shown\.$/);
    expect(shouldShow({ ...base, enabled: false })).toBe(false);
    expect(shouldShow({ ...base, permission: 'default' })).toBe(false);
    expect(shouldShow({ ...base, permission: 'denied' })).toBe(false);
    expect(shouldShow({ ...base, permission: undefined })).toBe(false);
  });

  it('explains unsupported cases', () => {
    expect(support({ hasApi: false, secure: true, permission: undefined }).state).toBe('unsupported');
    const ins = support({ hasApi: true, secure: false, permission: 'default' });
    expect(ins.state).toBe('insecure');
    expect(ins.note).toContain('needs https or localhost, e.g. an ssh tunnel or Tailscale serve');
    const den = support({ hasApi: true, secure: true, permission: 'denied' });
    expect(den.state).toBe('denied');
    expect(den.note).toContain('System Settings');
    expect(support({ hasApi: true, secure: true, permission: 'default' }).state).toBe('default');
    expect(support({ hasApi: true, secure: true, permission: 'granted' }).state).toBe('granted');
  });

  it('only accepts in-app hash routes', () => {
    expect(safeRoute('#/task/T1')).toBe('#/task/T1');
    expect(safeRoute('https://evil.example')).toBeNull();
  });
});
