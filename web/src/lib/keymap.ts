// Key normalisation + Helix-flavoured multi-key sequence matcher. Pure (no DOM state).

export interface Binding {
  /** Space-separated key tokens, e.g. "space i", "g g", "[ t", "ctrl-k". */
  keys: string;
  command: string;
}

/** Default bindings: keys -> command ids (see commands.ts). User overrides could replace this table. */
export const DEFAULT_BINDINGS: Binding[] = [
  { keys: 'ctrl-k', command: 'palette.open' },
  { keys: 'space space', command: 'palette.open' },
  { keys: 'space i', command: 'view.inbox' },
  { keys: 'space b', command: 'view.board' },
  { keys: 'space t', command: 'view.tree' },
  { keys: 'space l', command: 'view.tasks' },
  { keys: 'space f', command: 'palette.tasks' },
  { keys: 'space r', command: 'palette.repos' },
  { keys: 'space p', command: 'palette.prs' },
  { keys: 'j', command: 'nav.down' },
  { keys: 'k', command: 'nav.up' },
  { keys: 'down', command: 'nav.down' },
  { keys: 'up', command: 'nav.up' },
  { keys: 'g g', command: 'nav.top' },
  { keys: 'g e', command: 'nav.bottom' },
  { keys: 'enter', command: 'task.open' },
  { keys: 'n', command: 'task.new' },
  { keys: '1', command: 'tab.transcript' },
  { keys: '2', command: 'tab.diff' },
  { keys: '3', command: 'tab.pr' },
  { keys: 'i', command: 'composer.focus' },
  { keys: 'y', command: 'permission.allow' },
  { keys: 'x', command: 'permission.deny' },
  { keys: 'ctrl-c', command: 'task.interrupt' },
  { keys: '[ t', command: 'diff.prevTurn' },
  { keys: '] t', command: 'diff.nextTurn' },
  { keys: '[ f', command: 'diff.prevFile' },
  { keys: '] f', command: 'diff.nextFile' },
  { keys: '[ h', command: 'diff.prevHunk' },
  { keys: '] h', command: 'diff.nextHunk' },
  // M2 hook: { keys: 'v', command: 'diff.select' }, { keys: 'c', command: 'diff.comment' }
  { keys: 'D', command: 'task.done' },
  { keys: 's', command: 'task.snooze' },
  { keys: 'esc', command: 'pane.back' },
  { keys: '?', command: 'help.toggle' },
];

const NAMED: Record<string, string> = {
  Escape: 'esc',
  Enter: 'enter',
  ' ': 'space',
  ArrowDown: 'down',
  ArrowUp: 'up',
  ArrowLeft: 'left',
  ArrowRight: 'right',
  Tab: 'tab',
  Backspace: 'backspace',
  PageDown: 'pagedown',
  PageUp: 'pageup',
  Home: 'home',
  End: 'end',
};

export interface KeyLike {
  key: string;
  ctrlKey?: boolean;
  metaKey?: boolean;
  altKey?: boolean;
  shiftKey?: boolean;
}

/** Normalise a KeyboardEvent to a token like "j", "J", "ctrl-k", "space", "esc". null = ignore (bare modifier). */
export function normalizeKey(e: KeyLike): string | null {
  const k = e.key;
  if (k === 'Shift' || k === 'Control' || k === 'Alt' || k === 'Meta' || k === 'CapsLock') return null;
  let name = NAMED[k] ?? k;
  if (e.altKey) return null;
  const mods: string[] = [];
  if (e.ctrlKey || e.metaKey) mods.push('ctrl');
  if (name.length > 1 && e.shiftKey) mods.push('shift');
  if (mods.includes('ctrl') && name.length === 1) name = name.toLowerCase();
  return [...mods, name].join('-');
}

export type MatchResult =
  | { kind: 'none' }
  | { kind: 'pending'; keys: string[]; exact: string | null; candidates: Binding[] }
  | { kind: 'match'; command: string; keys: string[] };

export class SequenceMatcher {
  private buf: string[] = [];
  private table: Array<{ tokens: string[]; b: Binding }> = [];

  constructor(bindings: Binding[]) {
    this.setBindings(bindings);
  }

  setBindings(bindings: Binding[]) {
    this.table = bindings.map((b) => ({ tokens: b.keys.trim().split(/\s+/), b }));
    this.buf = [];
  }

  get pending(): string[] {
    return [...this.buf];
  }

  reset() {
    this.buf = [];
  }

  /**
   * Feed one normalised key. A complete binding that is also a prefix of a longer one returns
   * `pending` with `exact` set; the caller fires `exact` on timeout via `flush()`.
   * A key that breaks a pending sequence is retried as the start of a fresh sequence (vim-style).
   */
  feed(key: string): MatchResult {
    const r = this.step([...this.buf, key]);
    if (r.kind === 'none' && this.buf.length > 0) {
      this.buf = [];
      return this.feed(key);
    }
    return r;
  }

  /** Timeout: fire the exact match for the pending buffer, if any. */
  flush(): string | null {
    const buf = this.buf;
    this.buf = [];
    const hit = this.table.find((t) => eq(t.tokens, buf));
    return hit ? hit.b.command : null;
  }

  private step(seq: string[]): MatchResult {
    const exact = this.table.find((t) => eq(t.tokens, seq));
    const longer = this.table.filter(
      (t) => t.tokens.length > seq.length && eq(t.tokens.slice(0, seq.length), seq),
    );
    if (longer.length > 0) {
      this.buf = seq;
      return {
        kind: 'pending',
        keys: seq,
        exact: exact ? exact.b.command : null,
        candidates: longer.map((t) => t.b),
      };
    }
    if (exact) {
      this.buf = [];
      return { kind: 'match', command: exact.b.command, keys: seq };
    }
    return { kind: 'none' };
  }
}

function eq(a: string[], b: string[]) {
  return a.length === b.length && a.every((x, i) => x === b[i]);
}

/** Pretty-print a binding for help/palette: "space i", "gg", "[t", "ctrl-k" -> "⌃K". */
export function formatKeys(keys: string): string {
  const toks = keys.split(/\s+/).map((t) => {
    if (t.startsWith('ctrl-')) return '⌃' + t.slice(5);
    if (t === 'esc') return 'esc';
    return t;
  });
  const single = toks.every((t) => t.length === 1);
  return single ? toks.join('') : toks.join(' ');
}
