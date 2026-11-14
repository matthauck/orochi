// Native host bridge: the macOS and iOS apps inject `window.__orochiHost` (docs/remote.md "Mac app"). Absent in a plain browser.

export type ProfileKind = 'local' | 'ssh' | 'url';
export interface HostProfile { name: string; kind: ProfileKind }
export interface Host { app: 'macos' | 'ios'; profile: string; profiles: HostProfile[] }

/** Validate an untrusted bridge object; null when malformed. */
export function parseHost(raw: unknown): Host | null {
  try {
    if (!raw || typeof raw !== 'object') return null;
    const r = raw as Record<string, unknown>;
    if ((r.app !== 'macos' && r.app !== 'ios') || typeof r.profile !== 'string' || !r.profile || !Array.isArray(r.profiles)) return null;
    const profiles: HostProfile[] = [];
    for (const p of r.profiles) {
      if (!p || typeof p !== 'object') return null;
      const { name, kind } = p as Record<string, unknown>;
      if (typeof name !== 'string' || !name || (kind !== 'local' && kind !== 'ssh' && kind !== 'url')) return null;
      profiles.push({ name, kind });
    }
    return { app: r.app, profile: r.profile, profiles };
  } catch {
    return null;
  }
}

const readHost = (): Host | null => {
  try {
    return parseHost((window as unknown as { __orochiHost?: unknown }).__orochiHost);
  } catch {
    return null;
  }
};

// Read once: the app injects it at document start, before our scripts.
const host: Host | null = readHost();

/** The current profile name, or null without the bridge. */
export const hostProfile = (): string | null => host?.profile ?? null;
/** Which native app embeds us ('macos' | 'ios'), or null in a plain browser. */
export const hostApp = (): Host['app'] | null => host?.app ?? null;
/** All profiles the host knows (empty without the bridge). */
export const hostProfiles = (): HostProfile[] => host?.profiles ?? [];

function post(msg: { type: 'openProfile'; name: string } | { type: 'editProfiles' }) {
  try {
    const w = window as unknown as { webkit?: { messageHandlers?: { orochiHost?: { postMessage?: (m: unknown) => void } } } };
    w.webkit?.messageHandlers?.orochiHost?.postMessage?.(msg);
  } catch {
    /* no bridge */
  }
}
export const openProfile = (name: string) => post({ type: 'openProfile', name });
export const editProfiles = () => post({ type: 'editProfiles' });

/** Palette commands for a host (none without one): switch to each other profile, plus edit. */
export function profileCommands(h: Host | null = host) {
  if (!h) return [];
  return [
    ...h.profiles.filter((p) => p.name !== h.profile).map((p) => ({
      id: `profile.open:${p.name}`,
      title: `Switch to profile: ${p.name}${p.kind === 'ssh' ? ' (ssh)' : ''}`,
      category: 'Profile',
      run: () => openProfile(p.name),
    })),
    { id: 'profile.edit', title: 'Edit profiles…', category: 'Profile', run: () => editProfiles() },
  ];
}
