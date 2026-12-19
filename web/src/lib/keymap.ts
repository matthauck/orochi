// Key normalisation + Helix-flavoured multi-key sequence matcher. Pure (no DOM state).

export interface Binding {
  /** Space-separated key tokens, e.g. "space i", "g g", "[ t", "ctrl-k". */
  keys: string;
  command: string;
  /**
   * Optional context. A scoped binding is only live while its scope is in the active scope list passed to
   * `SequenceMatcher.feed`, and wins over an unscoped binding of the same keys. Scopes (see commands.ts
   * `activeScopes`): `list` (task list focused), `pane` (task pane focused), `diff` (Diff tab in the pane), `terminal` (Terminal tab in the pane), `report` (Report tab in the pane),
   * `select` (line-select mode), `comment` (a comment card has DOM focus), `pr` (a pull request is open in the pane),
   * `files` (a PR's Files changed tab), `tree` (the diff file tree has keyboard focus), `find` (the in-app find bar is open), `repos` (the Repos page is open).
   */
  scope?: Scope;
}

export type Scope = 'list' | 'pane' | 'diff' | 'terminal' | 'report' | 'select' | 'comment' | 'pr' | 'files' | 'tree' | 'find' | 'repos';

/** Default bindings: keys -> command ids (see commands.ts). User overrides could replace this table. */
export const DEFAULT_BINDINGS: Binding[] = [
  // ---- Everywhere ----
  { keys: 'ctrl-k', command: 'palette.open' },
  { keys: 'ctrl-b', command: 'view.toggleList' },
  { keys: 'j', command: 'nav.down' },
  { keys: 'k', command: 'nav.up' },
  { keys: 'down', command: 'nav.down' },
  { keys: 'up', command: 'nav.up' },
  { keys: 'home', command: 'nav.top' },
  { keys: 'end', command: 'nav.bottom' },
  { keys: 'pagedown', command: 'nav.pageDown' },
  { keys: 'pageup', command: 'nav.pageUp' },
  // Arrow focus moves: left = list, right = the open pane (up / down are j / k above).
  { keys: 'left', command: 'focus.list', scope: 'pane' },
  { keys: 'right', command: 'focus.pane', scope: 'list' },
  { keys: 'right', command: 'pr.openWork', scope: 'pr' },
  { keys: 'enter', command: 'task.open' },
  { keys: 'n', command: 'task.new' },
  { keys: 'ctrl-n', command: 'task.new' }, // cmd-n too (normalizeKey folds meta into ctrl); handled in App.svelte so it works in text fields
  { keys: 'i', command: 'composer.focus' },
  { keys: 'y', command: 'permission.allow' },
  { keys: 'x', command: 'permission.deny' },
  { keys: 'ctrl-c', command: 'task.interrupt' },
  { keys: 'u', command: 'pr.toggleSeen' },
  { keys: '/', command: 'list.filter' },
  { keys: ':', command: 'cmdline.open' },
  { keys: 'esc', command: 'pane.back' },
  { keys: '?', command: 'help.toggle' },
  { keys: '1', command: 'pr.tab.overview', scope: 'pr' },
  { keys: '2', command: 'pr.tab.files', scope: 'pr' },
  { keys: '1', command: 'tab.transcript' },
  { keys: '2', command: 'tab.diff' },
  { keys: '3', command: 'tab.terminal' },
  { keys: '4', command: 'task.tab.pr' },
  { keys: '5', command: 'tab.report' },
  // On the Report tab: move between items, open one, answer it (docs/report.md).
  { keys: 'j', command: 'report.next', scope: 'report' },
  { keys: 'k', command: 'report.prev', scope: 'report' },
  { keys: 'down', command: 'report.next', scope: 'report' },
  { keys: 'up', command: 'report.prev', scope: 'report' },
  { keys: 'enter', command: 'report.toggle', scope: 'report' },
  { keys: 'a', command: 'report.accept', scope: 'report' },
  { keys: 'f', command: 'report.fix', scope: 'report' },
  { keys: 'd', command: 'report.decline', scope: 'report' },
  { keys: 'c', command: 'report.comment', scope: 'report' },
  { keys: 'e', command: 'report.change', scope: 'report' },
  { keys: 't', command: 'report.task', scope: 'report' },
  { keys: 'o', command: 'report.open', scope: 'report' },
  { keys: 'u', command: 'report.undo', scope: 'report' },
  { keys: 'ctrl-enter', command: 'report.send', scope: 'report' },
  // On the Terminal tab (keyboard outside the terminal, after Esc Esc): give it the keyboard again.
  { keys: 'i', command: 'terminal.focus', scope: 'terminal' },
  { keys: 'enter', command: 'terminal.focus', scope: 'terminal' },
  { keys: 'ctrl-enter', command: 'comments.send', scope: 'pane' },

  // ---- g = GO somewhere (navigation only) ----
  { keys: 'g i', command: 'view.inbox' },
  { keys: 'g t', command: 'view.tasks' },
  { keys: 'g p', command: 'view.prs' },
  { keys: 'g r', command: 'view.repos' },
  { keys: 'g s', command: 'view.forge' },
  { keys: 'g u', command: 'rules.open' },
  { keys: 'g o', command: 'pr.forge' },
  { keys: 'g g', command: 'nav.top' },
  { keys: 'g e', command: 'nav.bottom' },
  { keys: 'g f', command: 'diff.tree.focus', scope: 'diff' },
  { keys: 'g f', command: 'diff.tree.focus', scope: 'files' },

  // ---- space = pickers, plus actions on the thing in front of you (offered only when they apply) ----
  { keys: 'space space', command: 'palette.open' },
  { keys: 'space t', command: 'palette.tasks' },
  { keys: 'space f', command: 'palette.files', scope: 'diff' },
  { keys: 'space f', command: 'palette.files', scope: 'files' },
  { keys: 'space p', command: 'palette.prs' },
  { keys: 'space r', command: 'task.rename' },
  { keys: 'space m', command: 'task.set_mode' },
  { keys: 'space M', command: 'task.set_model' },
  { keys: 'space E', command: 'task.set_effort' },
  { keys: 'space e', command: 'diff.tree', scope: 'diff' },
  { keys: 'space e', command: 'diff.tree', scope: 'files' },
  { keys: 'space w', command: 'pr.workOn' },
  { keys: 'space A', command: 'task.archiveToggle' },
  { keys: 'space z', command: 'task.rewind' },
  { keys: 'space F', command: 'task.fork' },
  { keys: 'space s', command: 'task.snooze' },
  { keys: 'space a', command: 'repos.add', scope: 'repos' },
  { keys: 'space d', command: 'repos.discover', scope: 'repos' },
  { keys: 'space c', command: 'comments.tray' },
  { keys: 'space n', command: 'comments.note' },

  // ---- [ / ] = previous / next within the current view ----
  { keys: '[ t', command: 'diff.prevTurn' },
  { keys: '] t', command: 'diff.nextTurn' },
  { keys: '[ f', command: 'diff.prevFile' },
  { keys: '] f', command: 'diff.nextFile' },
  { keys: '[ h', command: 'diff.prevHunk' },
  { keys: '] h', command: 'diff.nextHunk' },
  { keys: '[ c', command: 'comment.prev', scope: 'diff' },
  { keys: '] c', command: 'comment.next', scope: 'diff' },

  // ---- Diff + line comments (scoped; `s` above is snooze in the list, send-comment on a focused comment) ----
  // The same file keys on a PR's Files changed tab (`files` scope); there is no line cursor there, so j / k scroll.
  { keys: '-', command: 'diff.toggleFile', scope: 'diff' },
  { keys: '-', command: 'diff.toggleFile', scope: 'files' },
  { keys: 'ctrl-d', command: 'diff.pageDown', scope: 'diff' },
  { keys: 'ctrl-u', command: 'diff.pageUp', scope: 'diff' },
  { keys: 'pagedown', command: 'diff.pageDown', scope: 'diff' },
  { keys: 'pageup', command: 'diff.pageUp', scope: 'diff' },
  { keys: 'ctrl-d', command: 'diff.pageDown', scope: 'files' },
  { keys: 'ctrl-u', command: 'diff.pageUp', scope: 'files' },
  { keys: 'pagedown', command: 'diff.pageDown', scope: 'files' },
  { keys: 'pageup', command: 'diff.pageUp', scope: 'files' },
  // ctrl-f (cmd-f) opens the in-app find: diff find on the diff / PR files views, DOM-text find in any other open pane (transcript, PR overview, Rules, Repos).
  { keys: 'ctrl-f', command: 'find.open' },
  { keys: 'n', command: 'find.next', scope: 'find' },
  { keys: 'N', command: 'find.prev', scope: 'find' },
  { keys: 'enter', command: 'find.next', scope: 'find' },
  { keys: 'shift-enter', command: 'find.prev', scope: 'find' },
  { keys: '/', command: 'find.focus', scope: 'find' },
  { keys: 'esc', command: 'find.close', scope: 'find' },
  // File tree focused (`g f`).
  { keys: 'j', command: 'tree.next', scope: 'tree' },
  { keys: 'k', command: 'tree.prev', scope: 'tree' },
  { keys: 'down', command: 'tree.next', scope: 'tree' },
  { keys: 'up', command: 'tree.prev', scope: 'tree' },
  { keys: 'pagedown', command: 'tree.pageDown', scope: 'tree' },
  { keys: 'pageup', command: 'tree.pageUp', scope: 'tree' },
  { keys: 'home', command: 'tree.top', scope: 'tree' },
  { keys: 'end', command: 'tree.bottom', scope: 'tree' },
  { keys: 'enter', command: 'tree.open', scope: 'tree' },
  { keys: 'esc', command: 'tree.cancel', scope: 'tree' },
  { keys: 'v', command: 'diff.select', scope: 'diff' },
  { keys: 'c', command: 'diff.comment', scope: 'diff' },
  { keys: 'f', command: 'diff.freeze', scope: 'diff' },
  { keys: 'F', command: 'diff.sinceFrozen', scope: 'diff' },
  { keys: 'esc', command: 'diff.cancel', scope: 'select' },
  { keys: 's', command: 'comment.send', scope: 'comment' },
  { keys: 'e', command: 'comment.edit', scope: 'comment' },
  { keys: 'd d', command: 'comment.delete', scope: 'comment' },
  { keys: 'r', command: 'comment.resolve', scope: 'comment' },
  { keys: 'R', command: 'comment.reply', scope: 'comment' },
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
  private available: ((command: string) => boolean) | undefined;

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
  feed(key: string, scopes?: readonly string[], available?: (command: string) => boolean): MatchResult {
    this.scopes = scopes;
    this.available = available;
    const r = this.step([...this.buf, key]);
    if (r.kind === 'none' && this.buf.length > 0) {
      this.buf = [];
      return this.feed(key, scopes, available);
    }
    return r;
  }

  /**
   * Bindings live for the current scopes, most specific first. `undefined` scopes = no filtering
   * (every binding live, table order). Otherwise unscoped bindings are always live, scoped ones only when
   * their scope is listed; earlier scopes in the list outrank later ones, and any scope outranks none.
   * When `available` was given, multi-key bindings whose command is unavailable are dead too (so a prefix with
   * no live continuation is not a prefix at all). Single-key bindings are never filtered that way: their
   * handlers decide for themselves whether to swallow the key.
   */
  private live(): Array<{ tokens: string[]; b: Binding }> {
    const sc = this.scopes;
    const av = this.available;
    let t = this.table;
    if (av) t = t.filter((x) => x.tokens.length === 1 || av(x.b.command));
    if (!sc) return t;
    const rank = (b: Binding) => (b.scope ? sc.indexOf(b.scope) : sc.length);
    return t.filter((x) => !x.b.scope || sc.includes(x.b.scope)).sort((a, b) => rank(a.b) - rank(b.b));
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
    if (!available(b.command)) continue;
    if (seen.has(b.keys)) continue;
    seen.add(b.keys);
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
