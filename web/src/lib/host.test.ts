import { afterEach, describe, expect, it, vi } from 'vitest';
import { editConfig, editProfiles, hostApp, openProfile, parseHost, parseTerminal, profileCommands, richPasteImages, terminalFont } from './host';

const good = { app: 'macos', profile: 'devbox', profiles: [{ name: 'local', kind: 'local' }, { name: 'devbox', kind: 'ssh' }, { name: 'ci', kind: 'url' }] };

describe('parseHost', () => {
  it('accepts a valid bridge', () => {
    expect(parseHost(good)).toEqual(good);
  });
  it('accepts the iOS app and returns its name', () => {
    expect(parseHost({ ...good, app: 'ios' })).toEqual({ ...good, app: 'ios' });
  });
  it('rejects malformed or absent bridges', () => {
    for (const bad of [undefined, null, 'x', 1, {}, { ...good, app: 'linux' }, { ...good, profile: '' }, { ...good, profiles: 'no' },
      { ...good, profiles: [{ name: 'a', kind: 'weird' }] }, { ...good, profiles: [null] }, { ...good, profiles: [{ kind: 'local' }] }]) {
      expect(parseHost(bad), JSON.stringify(bad)).toBeNull();
    }
  });
});

describe('terminal', () => {
  it('keeps a valid terminal font', () => {
    const t = { fontFamily: ['Monaco', 'JetBrains Mono'], fontSize: 14 };
    expect(parseHost({ ...good, terminal: t })?.terminal).toEqual(t);
  });
  it('drops a malformed terminal but keeps the bridge', () => {
    for (const bad of [null, 'x', 1, {}, { fontFamily: 'Monaco' }, { fontFamily: [], fontSize: '14' }, { fontSize: 400 }]) {
      expect(parseHost({ ...good, terminal: bad }), JSON.stringify(bad)).toEqual(good);
    }
  });
  it('keeps only safe family names and a sane size', () => {
    expect(parseTerminal({ fontFamily: ['Monaco', 'x"; } body {', '', '  Menlo  ', 3], fontSize: 2 })).toEqual({ fontFamily: ['Monaco', 'Menlo'] });
    expect(parseTerminal({ fontSize: 12.5 })).toEqual({ fontFamily: [], fontSize: 12.5 });
  });
  it('puts the host fonts before the fallback', () => {
    expect(terminalFont({ fontFamily: ['Monaco', 'Fira Code'], fontSize: 14 }, 'ui-monospace, monospace', 13))
      .toEqual({ fontFamily: '"Monaco", "Fira Code", ui-monospace, monospace', fontSize: 14 });
    expect(terminalFont({ fontFamily: [] }, 'monospace', 13)).toEqual({ fontFamily: 'monospace', fontSize: 13 });
    expect(terminalFont(null, 'monospace', 13)).toEqual({ fontFamily: 'monospace', fontSize: 13 });
  });
});

describe('profileCommands', () => {
  it('is empty without the bridge', () => {
    expect(profileCommands(null)).toEqual([]);
  });
  it('lists every profile but the current one, plus edit', () => {
    const cmds = profileCommands(parseHost(good));
    expect(cmds.map((c) => c.id)).toEqual(['profile.open:local', 'profile.open:ci', 'profile.edit']);
    expect(cmds[0].title).toBe('Switch to profile: local');
    expect(cmds.every((c) => c.category === 'Profile')).toBe(true);
    expect(profileCommands(parseHost({ ...good, profile: 'local' }))[0].title).toBe('Switch to profile: devbox (ssh)');
  });
  it('offers to edit the config only in the Mac app on the local profile', () => {
    const ids = (h: unknown) => profileCommands(parseHost(h)).map((c) => c.id);
    expect(ids({ ...good, profile: 'local' })).toContain('config.edit');
    expect(ids(good)).not.toContain('config.edit');
    expect(ids({ ...good, app: 'ios', profile: 'local' })).not.toContain('config.edit');
  });
});

describe('postMessage', () => {
  afterEach(() => vi.unstubAllGlobals());
  it('posts to the orochiHost handler', () => {
    const postMessage = vi.fn();
    vi.stubGlobal('window', { webkit: { messageHandlers: { orochiHost: { postMessage } } } });
    openProfile('devbox');
    editProfiles();
    editConfig();
    expect(postMessage.mock.calls).toEqual([[{ type: 'openProfile', name: 'devbox' }], [{ type: 'editProfiles' }], [{ type: 'editConfig' }]]);
  });
  it('is a no-op without the bridge or when it throws', () => {
    vi.stubGlobal('window', {});
    expect(() => { openProfile('x'); editProfiles(); }).not.toThrow();
    vi.stubGlobal('window', { webkit: { messageHandlers: { orochiHost: { postMessage: () => { throw new Error('boom'); } } } } });
    expect(() => openProfile('x')).not.toThrow();
  });
});

describe('hostApp', () => {
  it('is null without the bridge', () => {
    expect(hostApp()).toBeNull();
  });
});

describe('richPasteImages', () => {
  afterEach(() => vi.unstubAllGlobals());
  const mac = { app: 'macos', profile: 'local', profiles: [], pasteImages: true } as const;

  it('gets the images from the Mac app', async () => {
    const win: Record<string, unknown> = {};
    const postMessage = vi.fn((m: { id: number }) => {
      const reply = win.__orochiPasteImages as (id: number, v: unknown) => void;
      reply(m.id + 1, []);
      reply(m.id, [{ name: 'a.png', type: 'image/png', data: btoa('png') }, { name: 'x', type: 'text/html', data: '' }, { name: 'b.png', type: 'image/png', data: '*' }]);
    });
    vi.stubGlobal('window', Object.assign(win, { webkit: { messageHandlers: { orochiHost: { postMessage } } } }));
    const got = await richPasteImages('\uFFFC', { ...mac, profiles: [] });
    expect(got.map((f) => [f.name, f.type, f.size])).toEqual([['a.png', 'image/png', 3]]);
    expect(postMessage).toHaveBeenCalledWith({ type: 'pasteImages', id: expect.any(Number), text: '\uFFFC' });
    expect(win.__orochiPasteImages).toBeUndefined();
  });

  it('has none without an app that can', async () => {
    expect(await richPasteImages('\uFFFC', null)).toEqual([]);
    expect(await richPasteImages('\uFFFC', { app: 'macos', profile: 'local', profiles: [] })).toEqual([]);
  });
});
