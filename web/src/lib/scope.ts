// Client scope (GET /api/whoami) and the native-shell re-auth throttle. Pure parts, unit tested.

export type Scope = 'full' | 'mobile';
export interface Whoami {
  client: string | null;
  scope: Scope;
  credential?: 'master' | 'session';
}

/** What an older daemon (no /api/whoami) and the mock both are. */
export const FULL_WHOAMI: Whoami = { client: null, scope: 'full', credential: 'master' };

export function normalizeWhoami(j: unknown): Whoami {
  const o = (j ?? {}) as Partial<Whoami>;
  return {
    client: typeof o.client === 'string' ? o.client : null,
    scope: o.scope === 'mobile' ? 'mobile' : 'full',
    credential: o.credential,
  };
}

/** Command ids a mobile client may not run (the daemon answers 403 to the routes behind them). */
const MOBILE_BLOCKED_COMMANDS = new Set([
  'permission.allow',
  'permission.deny',
  'shell.send_last',
  'shell.stop',
  'tab.terminal',
  'task.delete',
  'claude.login',
  'terminal.focus',
]);
export const commandAllowedFor = (scope: Scope, id: string): boolean => scope !== 'mobile' || !MOBILE_BLOCKED_COMMANDS.has(id);

// ---------- re-auth after a 401 ----------

/** Minimum gap between two requests to the native shell. */
export const REAUTH_MIN_GAP_MS = 10_000;
/** How long 401s may continue after the first request before the paste-token page shows. */
export const REAUTH_GRACE_MS = 20_000;

export interface ReauthState {
  /** When the last request went to the native shell. */
  lastPostAt: number | null;
  /** When the current run of 401s first asked the native shell. */
  episodeStart: number | null;
}
export const initialReauth = (): ReauthState => ({ lastPostAt: null, episodeStart: null });

export interface ReauthStep {
  state: ReauthState;
  /** Post `{}` to the native handler now. */
  post: boolean;
  /** Show the paste-token page. */
  showPaste: boolean;
}

/** Decide what a 401 at `now` does. `native`: the shell's `orochiReauth` handler exists. */
export function onUnauthorized(s: ReauthState, now: number, native: boolean): ReauthStep {
  if (!native) return { state: s, post: false, showPaste: true };
  const post = s.lastPostAt === null || now - s.lastPostAt >= REAUTH_MIN_GAP_MS;
  const episodeStart = s.episodeStart ?? now;
  const state: ReauthState = { lastPostAt: post ? now : s.lastPostAt, episodeStart };
  return { state, post, showPaste: now - episodeStart >= REAUTH_GRACE_MS };
}

/** A successful response ends the episode (the post throttle is time based and stays). */
export const onAuthorized = (s: ReauthState): ReauthState => (s.episodeStart === null ? s : { ...s, episodeStart: null });
