// Key normalisation + Helix-flavoured multi-key sequence matcher. Pure (no DOM state).

export interface Binding {
  /** Space-separated key tokens, e.g. "space i", "g g", "[ t", "ctrl-k". */
  keys: string;
  command: string;
  /**
   * Optional context. A scoped binding is only live while its scope is in the active scope list passed to
   * `SequenceMatcher.feed`, and wins over an unscoped binding of the same keys. Scopes (see commands.ts
   * `activeScopes`): `list` (task list focused), `pane` (task pane focused), `diff` (Diff tab in the pane),
   * `select` (line-select mode), `comment` (a comment card has DOM focus), `draft` (a pending draft is focused: list cursor on a draft row, or a draft open in the pane), `pr` (a pull request is open in the pane).
   */
  scope?: Scope;
}

export type Scope = 'list' | 'pane' | 'diff' | 'select' | 'comment' | 'draft' | 'pr';

/** Default bindings: keys -> command ids (see commands.ts). User overrides could replace this table. */
export const DEFAULT_BINDINGS: Binding[] = [
  { keys: 'ctrl-k', command: 'palette.open' },
  { keys: 'ctrl-b', command: 'view.toggleList' },
  { keys: 'g b', command: 'view.toggleList' },
  { keys: 'space space', command: 'palette.open' },
  { keys: 'space i', command: 'view.inbox' },
  { keys: 'space b', command: 'view.board' },
  { keys: 'space t', command: 'view.tree' },
  { keys: 'space l', command: 'view.tasks' },
  { keys: 'space f', command: 'palette.tasks' },
  { keys: 'space R', command: 'palette.repos' },
  { keys: 'space r', command: 'task.rename' },
  { keys: 'ctrl-r', command: 'task.rename' },
  { keys: 'space p', command: 'palette.prs' },
  { keys: 'space d', command: 'view.drafts' },
  { keys: 'space o', command: 'view.prs' },
  { keys: 'space u', command: 'rules.open' },
  { keys: 'space m', command: 'task.set_mode' },
  { keys: 'space M', command: 'task.set_model' },
  { keys: 'space e', command: 'task.set_effort' },
  { keys: 'j', command: 'nav.down' },
  { keys: 'k', command: 'nav.up' },
  { keys: 'down', command: 'nav.down' },
  { keys: 'up', command: 'nav.up' },
  { keys: 'home', command: 'nav.top' },
  { keys: 'end', command: 'nav.bottom' },
  // Arrow focus moves: left = list, right = the open pane (up / down are j / k above).
  { keys: 'left', command: 'focus.list', scope: 'pane' },
  { keys: 'right', command: 'focus.pane', scope: 'list' },
  { keys: 'g g', command: 'nav.top' },
  { keys: 'g e', command: 'nav.bottom' },
  { keys: 'enter', command: 'task.open' },
  { keys: 'n', command: 'task.new' },
  { keys: '1', command: 'pr.tab.overview', scope: 'pr' },
  { keys: '2', command: 'pr.tab.files', scope: 'pr' },
  { keys: '[ f', command: 'pr.file.prev', scope: 'pr' },
  { keys: '] f', command: 'pr.file.next', scope: 'pr' },
  { keys: '1', command: 'tab.transcript' },
  { keys: '2', command: 'tab.diff' },
  { keys: 'i', command: 'composer.focus' },
  { keys: 'y', command: 'permission.allow' },
  { keys: 'x', command: 'permission.deny' },
  // M4: with a pending draft focused, y / x approve (after a confirm step) / discard it.
  { keys: 'y', command: 'draft.approve', scope: 'draft' },
  { keys: 'x', command: 'draft.discard', scope: 'draft' },
  { keys: 'e', command: 'draft.edit', scope: 'draft' },
  { keys: 'ctrl-c', command: 'task.interrupt' },
  { keys: '[ t', command: 'diff.prevTurn' },
  { keys: '] t', command: 'diff.nextTurn' },
  { keys: '[ f', command: 'diff.prevFile' },
  { keys: '] f', command: 'diff.nextFile' },
  { keys: '[ h', command: 'diff.prevHunk' },
  { keys: '] h', command: 'diff.nextHunk' },
  // M2 line comments. `s` is scoped: snooze in the list, send-comment on a focused comment.
  { keys: 'v', command: 'diff.select', scope: 'diff' },
  { keys: 'c', command: 'diff.comment', scope: 'diff' },
  { keys: 'esc', command: 'diff.cancel', scope: 'select' },
  { keys: '[ c', command: 'comment.prev', scope: 'diff' },
  { keys: '] c', command: 'comment.next', scope: 'diff' },
  { keys: 's', command: 'comment.send', scope: 'comment' },
  { keys: 'e', command: 'comment.edit', scope: 'comment' },
  { keys: 'd d', command: 'comment.delete', scope: 'comment' },
  { keys: 'r', command: 'comment.resolve', scope: 'comment' },
  { keys: 'R', command: 'comment.reply', scope: 'comment' },
  { keys: 'ctrl-enter', command: 'comments.send', scope: 'pane' },
  { keys: 'space c', command: 'comments.tray' },
  { keys: 'space n', command: 'comments.note' },
  { keys: 'D', command: 'task.done' },
  { keys: 'A', command: 'task.archive' },
  { keys: 'U', command: 'task.unarchive' },
  { keys: 'X', command: 'task.delete' },
  { keys: 'space A', command: 'tasks.archive_done' },
  { keys: 'g a', command: 'view.showArchived' },
  { keys: 's', command: 'task.snooze', scope: 'list' },
  { keys: 's', command: 'task.snooze', scope: 'pane' },
  // PR inbox: triage from the list or the open PR.
  { keys: 'u', command: 'pr.toggleSeen' },
  { keys: 'S', command: 'view.sort' },
  { keys: 'g t', command: 'prs.table' },
  { keys: 'g R', command: 'forge.poll' },
  { keys: 'g r', command: 'pr.refresh' },
  { keys: 'space v', command: 'pr.review' },
  { keys: 'space a', command: 'pr.address' },
  { keys: 'g o', command: 'pr.forge' },
  { keys: '*', command: 'author.watch' },
  { keys: 'm', command: 'author.mute' },
  { keys: '/', command: 'list.filter' },
  { keys: ':', command: 'cmdline.open' },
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
  private scopes: readonly string[] | undefined;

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
  feed(key: string, scopes?: readonly string[]): MatchResult {
    this.scopes = scopes;
    const r = this.step([...this.buf, key]);
    if (r.kind === 'none' && this.buf.length > 0) {
      this.buf = [];
      return this.feed(key, scopes);
    }
    return r;
  }

  /**
   * Bindings live for the current scopes, most specific first. `undefined` scopes = no filtering
   * (every binding live, table order). Otherwise unscoped bindings are always live, scoped ones only when
   * their scope is listed; earlier scopes in the list outrank later ones, and any scope outranks none.
   */
  private live(): Array<{ tokens: string[]; b: Binding }> {
    const sc = this.scopes;
    if (!sc) return this.table;
    const rank = (b: Binding) => (b.scope ? sc.indexOf(b.scope) : sc.length);
    return this.table.filter((t) => !t.b.scope || sc.includes(t.b.scope)).sort((a, b) => rank(a.b) - rank(b.b));
  }

  /** Timeout: fire the exact match for the pending buffer, if any. */
  flush(): string | null {
    const buf = this.buf;
    this.buf = [];
    const hit = this.live().find((t) => eq(t.tokens, buf));
    return hit ? hit.b.command : null;
  }

  private step(seq: string[]): MatchResult {
    const live = this.live();
    const exact = live.find((t) => eq(t.tokens, seq));
    const longer = live.filter(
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

export interface NextKey {
  /** Display form of the next key token ("g", "space", "⌃k"). */
  key: string;
  /** Command title when the key completes a binding, else "+N more…" for a deeper prefix. */
  label: string;
}

const keyRank = (tok: string) => (/^[a-z]$/.test(tok) ? 0 : /^[A-Z]$/.test(tok) ? 1 : /^[0-9]$/.test(tok) ? 2 : 3);

/**
 * The "which key" list: what each possible next key does after `pending`. `candidates` are the bindings
 * `SequenceMatcher.feed` reported (already limited to the live scopes, most specific first). Duplicates of the
 * same key sequence collapse to the first (the one that would fire); `available` drops commands whose `when`
 * is false. Sorted: a-z, A-Z, digits, then the rest.
 */
export function nextKeys(
  pending: readonly string[],
  candidates: readonly Binding[],
  title: (command: string) => string | undefined,
  available: (command: string) => boolean = () => true,
): NextKey[] {
  const n = pending.length;
  const seen = new Set<string>();
  const groups = new Map<string, { leaf: Binding | null; more: number }>();
  for (const b of candidates) {
    const toks = b.keys.trim().split(/\s+/);
    if (toks.length <= n || !pending.every((p, i) => toks[i] === p)) continue;
    if (seen.has(b.keys)) continue;
    seen.add(b.keys);
    if (!available(b.command)) continue;
    const g = groups.get(toks[n]) ?? { leaf: null, more: 0 };
    if (toks.length === n + 1) g.leaf = g.leaf ?? b;
    else g.more++;
    groups.set(toks[n], g);
  }
  return [...groups.entries()]
    .sort(([a], [b]) => keyRank(a) - keyRank(b) || (a < b ? -1 : a > b ? 1 : 0))
    .map(([tok, g]) => ({
      key: formatKeys(tok),
      label: g.leaf ? (title(g.leaf.command) ?? g.leaf.command) : `+${g.more} more…`,
    }));
}
