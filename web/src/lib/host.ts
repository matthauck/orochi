// Native host bridge: the macOS and iOS apps inject `window.__orochiHost` (docs/remote.md "Mac app"). Absent in a plain browser.

export type ProfileKind = 'local' | 'ssh' | 'url';
export interface HostProfile { name: string; kind: ProfileKind }
/** The user's own terminal font, read by the app on the machine it runs on (the Mac app: Ghostty's config).
 *  Colors stay orochi's. */
export interface HostTerminal { fontFamily: string[]; fontSize?: number }
export interface Host { app: 'macos' | 'ios'; profile: string; profiles: HostProfile[]; terminal?: HostTerminal;
  /** It answers `pasteImages` messages. */
  pasteImages?: true }

/** Validate the bridge's `terminal`, keeping what is well formed; undefined when nothing is. */
export function parseTerminal(raw: unknown): HostTerminal | undefined {
  if (!raw || typeof raw !== 'object') return undefined;
  const r = raw as Record<string, unknown>;
  // Family names end up in a CSS font-family list: no quotes, backslashes or list syntax.
  const fontFamily = Array.isArray(r.fontFamily)
    ? r.fontFamily.filter((f): f is string => typeof f === 'string' && /^[^"'\\,;{}<>]{1,100}$/.test(f.trim())).map((f) => f.trim())
    : [];
  const fontSize = typeof r.fontSize === 'number' && r.fontSize >= 4 && r.fontSize <= 72 ? r.fontSize : undefined;
  if (!fontFamily.length && fontSize === undefined) return undefined;
  return { fontFamily, ...(fontSize !== undefined ? { fontSize } : {}) };
}

/** The terminal's CSS font-family list and size: the host's families (quoted) before `fallback`, its size or `size`. */
export function terminalFont(t: HostTerminal | null, fallback: string, size: number): { fontFamily: string; fontSize: number } {
  const families = (t?.fontFamily ?? []).map((f) => `"${f}"`);
  return { fontFamily: [...families, fallback].join(', '), fontSize: t?.fontSize ?? size };
}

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
    const terminal = parseTerminal(r.terminal);
    return { app: r.app, profile: r.profile, profiles, ...(terminal ? { terminal } : {}), ...(r.pasteImages === true ? { pasteImages: true as const } : {}) };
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
/** The user's terminal font from the host machine, or null (plain browser, nothing configured). */
export const hostTerminal = (): HostTerminal | null => host?.terminal ?? null;
/** All profiles the host knows (empty without the bridge). */
export const hostProfiles = (): HostProfile[] => host?.profiles ?? [];

function post(msg: { type: 'openProfile'; name: string } | { type: 'editProfiles' } | { type: 'editConfig' } | { type: 'pasteImages'; id: number; text: string }) {
  try {
    const w = window as unknown as { webkit?: { messageHandlers?: { orochiHost?: { postMessage?: (m: unknown) => void } } } };
    w.webkit?.messageHandlers?.orochiHost?.postMessage?.(msg);
  } catch {
    /* no bridge */
  }
}
export const openProfile = (name: string) => post({ type: 'openProfile', name });
export const editProfiles = () => post({ type: 'editProfiles' });
/** Open this machine's config.toml in an editor (the Mac app; it reloads the config afterwards). */
export const editConfig = () => post({ type: 'editConfig' });

/** Palette commands for a host (none without one): switch to each other profile, plus edit. The
 *  Mac app can also edit config.toml, when this window's daemon is the local one. */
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
    ...(h.app === 'macos' && h.profiles.some((p) => p.name === h.profile && p.kind === 'local')
      ? [{ id: 'config.edit', title: 'Edit config…', category: 'Config', run: () => editConfig() }]
      : []),
  ];
}

/** The images of a host's `pasteImages` answer (`[{name, type, data: base64}]`); malformed ones are dropped. */
export function parsePastedImages(raw: unknown): File[] {
  if (!Array.isArray(raw)) return [];
  const out: File[] = [];
  for (const r of raw as Record<string, unknown>[]) {
    if (!r || typeof r.name !== 'string' || typeof r.type !== 'string' || !r.type.startsWith('image/') || typeof r.data !== 'string') continue;
    try {
      out.push(new File([Uint8Array.from(atob(r.data), (c) => c.charCodeAt(0))], r.name, { type: r.type }));
    } catch {
      /* not base64 */
    }
  }
  return out;
}

let pasteId = 0;
/**
 * The images in the rich text just pasted, which only the Mac app can read off the clipboard; none
 * without it. `text` is the plain text of the paste: the app answers only when that is what the
 * clipboard holds.
 */
export function richPasteImages(text: string, h: Host | null = host): Promise<File[]> {
  if (!h?.pasteImages) return Promise.resolve([]);
  const w = window as unknown as { __orochiPasteImages?: (id: number, images: unknown) => void };
  const id = ++pasteId;
  return new Promise((resolve) => {
    const done = (files: File[]) => {
      clearTimeout(timer);
      if (pasteId === id) delete w.__orochiPasteImages;
      resolve(files);
    };
    const timer = setTimeout(() => done([]), 5000);
    w.__orochiPasteImages = (got, images) => {
      if (got === id) done(parsePastedImages(images));
    };
    post({ type: 'pasteImages', id, text });
  });
}
