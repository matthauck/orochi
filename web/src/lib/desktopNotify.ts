// Browser (desktop) notifications for daemon `notification` events. Pure helpers; the wiring
// (permission prompt, Notification objects, navigation) lives in app.svelte.ts.

export const STORAGE_KEY = 'orochi.desktopNotify';

export type Permission = 'default' | 'granted' | 'denied';

type KV = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;

function defaultStorage(): KV | null {
  try {
    return typeof localStorage === 'undefined' ? null : localStorage;
  } catch {
    return null;
  }
}

/** Per-device toggle; off unless explicitly enabled. Never throws (storage may be blocked). */
export function readEnabled(storage: KV | null = defaultStorage()): boolean {
  try {
    return storage?.getItem(STORAGE_KEY) === '1';
  } catch {
    return false;
  }
}

export function writeEnabled(on: boolean, storage: KV | null = defaultStorage()): void {
  try {
    if (on) storage?.setItem(STORAGE_KEY, '1');
    else storage?.removeItem(STORAGE_KEY);
  } catch {
    /* ignore */
  }
}

/** Same kind + route replaces the earlier notification instead of stacking. */
export const notifyTag = (kind: string, route: string) => `orochi:${kind}:${route}`;

export interface ShowInput {
  enabled: boolean;
  permission: Permission | undefined;
  visibility: string;
  hasFocus: boolean;
  /** The notification's route (`#/task/<id>`, `#/inbox`, ...). */
  route?: string;
  /** What the app shows now (`location.hash`). */
  current?: string;
}

/**
 * Notify only when enabled and allowed. While the app is the focused window, skip just the one about what it
 * shows right now: focus is a poor sign of attention (over Screen Sharing the Mac keeps the app focused while
 * you look elsewhere), and a different task finishing is news either way.
 */
export function shouldShow(i: ShowInput): boolean {
  return skipReason(i) === null;
}

/** Why a notification is not shown (for the bell's "last notification" line), or null when it is. */
export function skipReason(i: ShowInput): string | null {
  if (!i.enabled) return 'notifications are off in this window';
  if (i.permission !== 'granted') return `no permission (${i.permission ?? 'unknown'})`;
  if (i.visibility !== 'visible' || !i.hasFocus) return null;
  return i.route && i.route !== i.current ? null : 'it was about what this window shows';
}

/** The last notification this page handled, for diagnosis. */
export interface LastNotify {
  at: number;
  title: string;
  /** null = shown. */
  skipped: string | null;
  /** Posting it threw (some browsers only allow service-worker notifications). */
  error?: string;
}

/** `Last notification (4:41 PM): "Turn finished" shown` / `... skipped: no permission (default)`. */
export function lastNotifyText(l: LastNotify | null): string {
  if (!l) return 'No notification has arrived in this window since it loaded.';
  const at = new Date(l.at).toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
  const what = l.error ? `failed: ${l.error}` : l.skipped ? `skipped: ${l.skipped}` : 'shown';
  return `Last notification (${at}): "${l.title}" ${what}.`;
}

export type Support =
  | { state: 'unsupported'; note: string }
  | { state: 'insecure'; note: string }
  | { state: 'denied'; note: string }
  | { state: 'default' | 'granted'; note: string };

export function support(env: { hasApi: boolean; secure: boolean; permission: Permission | undefined }): Support {
  if (!env.hasApi) return { state: 'unsupported', note: 'This browser has no Notification API.' };
  if (!env.secure) {
    return {
      state: 'insecure',
      note: 'Browsers only allow notifications on https or localhost: needs https or localhost, e.g. an ssh tunnel or Tailscale serve.',
    };
  }
  if (env.permission === 'denied') {
    return { state: 'denied', note: 'Notifications are blocked: allow it in System Settings / browser site settings.' };
  }
  if (env.permission === 'granted') return { state: 'granted', note: 'Desktop notifications are allowed.' };
  return { state: 'default', note: 'Click to allow desktop notifications.' };
}

/** Navigate target for a notification click; only in-app hash routes are accepted. */
export const safeRoute = (route: string): string | null => (route.startsWith('#/') ? route : null);
