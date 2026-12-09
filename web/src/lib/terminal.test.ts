import { describe, expect, it } from 'vitest';
import { DOUBLE_ESC_MS, EscPair, routeKey, terminalUrl } from './terminal';

const key = (k: string, code = '', mods: Partial<KeyboardEvent> = {}) => ({
  key: k, code, metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, repeat: false, ...mods,
});

describe('routeKey', () => {
  it('sends a single Esc to the shell and leaves on a quick second one', () => {
    const p = new EscPair();
    expect(routeKey(key('Escape'), p, 1000)).toBe('term');
    expect(routeKey(key('Escape'), p, 1000 + DOUBLE_ESC_MS - 1)).toBe('leave');
    // A third Esc starts over.
    expect(routeKey(key('Escape'), p, 1000 + DOUBLE_ESC_MS)).toBe('term');
  });

  it('does not count slow Escs, held-down repeats or Escs with other keys between', () => {
    const p = new EscPair();
    expect(routeKey(key('Escape'), p, 0)).toBe('term');
    expect(routeKey(key('Escape'), p, DOUBLE_ESC_MS + 1)).toBe('term');
    expect(routeKey(key('Escape', '', { repeat: true }), p, DOUBLE_ESC_MS + 2)).toBe('term');
    expect(routeKey(key('j', 'KeyJ'), p, DOUBLE_ESC_MS + 3)).toBe('term');
    expect(routeKey(key('Escape'), p, DOUBLE_ESC_MS + 4)).toBe('term');
    expect(routeKey(key('Escape', '', { altKey: true }), p, DOUBLE_ESC_MS + 5)).toBe('term');
  });

  it('gives Cmd shortcuts to the app, except copy and paste', () => {
    const p = new EscPair();
    expect(routeKey(key('k', 'KeyK', { metaKey: true }), p, 0)).toBe('app');
    expect(routeKey(key('c', 'KeyC', { metaKey: true }), p, 0)).toBe('native');
    expect(routeKey(key('v', 'KeyV', { metaKey: true }), p, 0)).toBe('native');
    // Real Control is the shell's (ctrl-c, ctrl-k, ctrl-b...).
    expect(routeKey(key('k', 'KeyK', { ctrlKey: true }), p, 0)).toBe('term');
    expect(routeKey(key('c', 'KeyC', { ctrlKey: true }), p, 0)).toBe('term');
  });
});

describe('terminalUrl', () => {
  it('builds the WebSocket URL with size and token', () => {
    (globalThis as { __OROCHI_TOKEN__?: unknown }).__OROCHI_TOKEN__ = 'tok en';
    try {
      expect(terminalUrl('T 1', 80, 24, { protocol: 'https:', host: 'h:1' })).toBe(
        'wss://h:1/api/tasks/T%201/terminal?cols=80&rows=24&token=tok+en',
      );
      expect(terminalUrl('T1', 80, 24, { protocol: 'http:', host: 'h' }).startsWith('ws://h/')).toBe(true);
    } finally {
      delete (globalThis as { __OROCHI_TOKEN__?: unknown }).__OROCHI_TOKEN__;
    }
  });
});
