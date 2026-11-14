import { afterEach, describe, expect, it, vi } from 'vitest';
import { editProfiles, hostApp, openProfile, parseHost, profileCommands } from './host';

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
});

describe('postMessage', () => {
  afterEach(() => vi.unstubAllGlobals());
  it('posts to the orochiHost handler', () => {
    const postMessage = vi.fn();
    vi.stubGlobal('window', { webkit: { messageHandlers: { orochiHost: { postMessage } } } });
    openProfile('devbox');
    editProfiles();
    expect(postMessage.mock.calls).toEqual([[{ type: 'openProfile', name: 'devbox' }], [{ type: 'editProfiles' }]]);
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
