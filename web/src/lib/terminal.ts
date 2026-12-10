// The task's terminal (Terminal tab): URL, keyboard routing, double-Esc. Pure, apart from `terminalCtl`.

import { getToken } from './api';

/** `GET /api/tasks/:id/terminal` as a WebSocket URL (the token goes in the query: browsers cannot set a header). */
export function terminalUrl(taskId: string, cols: number, rows: number, loc: Pick<Location, 'protocol' | 'host'> = location): string {
  const proto = loc.protocol === 'https:' ? 'wss:' : 'ws:';
  const q = new URLSearchParams({ cols: String(cols), rows: String(rows) });
  const tok = getToken();
  if (tok) q.set('token', tok);
  return `${proto}//${loc.host}/api/tasks/${encodeURIComponent(taskId)}/terminal?${q}`;
}

/** Two Escs this close together leave the terminal; a lone Esc reaches the shell this much later. */
export const DOUBLE_ESC_MS = 300;

/** Where a keydown in the terminal goes. */
export type KeyRoute =
  /** To the shell (ghostty-web encodes it), after any held Esc. */
  | 'term'
  /** Hold this Esc: the shell gets it when the pair window passes or another key comes, not if a second Esc
   * leaves. Sent at once, it would sit in the shell as an Esc prefix (zsh, readline) and garble the first key
   * typed on coming back (an arrow turning into `[A`). */
  | 'hold'
  /** Leave the terminal: the second Esc of a quick pair (the held first one is dropped). */
  | 'leave'
  /** To the app (Cmd shortcuts: palette, new task, ...); the shell never sees it. */
  | 'app'
  /** The browser's own handling (Cmd-C / Cmd-V: copy and paste). */
  | 'native';

/** Watches Escs for the leave-the-terminal pair. */
export class EscPair {
  private last = -Infinity;
  /** `true` when this Esc, at `now` ms, completes a pair (and resets, so a third does not count again). */
  hit(now: number): boolean {
    if (now - this.last <= DOUBLE_ESC_MS) {
      this.last = -Infinity;
      return true;
    }
    this.last = now;
    return false;
  }
  reset() {
    this.last = -Infinity;
  }
}

type KeyLike = Pick<KeyboardEvent, 'key' | 'code' | 'metaKey' | 'ctrlKey' | 'altKey' | 'shiftKey' | 'repeat'>;

/** Route a keydown in the terminal. */
export function routeKey(e: KeyLike, pair: EscPair, now: number): KeyRoute {
  if (e.key === 'Escape' && !e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey) {
    if (e.repeat) return 'term';
    return pair.hit(now) ? 'leave' : 'hold';
  }
  pair.reset();
  if (e.metaKey) return e.code === 'KeyC' || e.code === 'KeyV' ? 'native' : 'app';
  return 'term';
}

/** Set by the mounted Terminal tab, so commands (`i` / `enter` on the tab) can give it the keyboard. */
export const terminalCtl: { focus: (() => void) | null } = { focus: null };
