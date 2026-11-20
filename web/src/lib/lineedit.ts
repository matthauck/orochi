// Readline / emacs-style line editing for text fields. The pure functions work on (value, selection) and return the
// edit to make; `installLineEdit` wires one document-level handler that applies them to every text field.

export type LineOp =
  | 'wordRubout' // ctrl-w
  | 'killToStart' // ctrl-u
  | 'killToEnd' // ctrl-k
  | 'yank' // ctrl-y
  | 'wordBack' // alt-b
  | 'wordForward' // alt-f
  | 'killWordForward' // alt-d
  | 'lineStart' // ctrl-a
  | 'lineEnd' // ctrl-e
  | 'charBack' // ctrl-b
  | 'charForward' // ctrl-f
  | 'deleteForward' // ctrl-d
  | 'deleteBack' // ctrl-h
  | 'lineUp' // ctrl-p (multi-line only)
  | 'lineDown'; // ctrl-n (multi-line only)

export interface LineEdit {
  /** Resulting value. */
  value: string;
  /** Resulting caret (selection collapsed here). */
  caret: number;
  /** Text removed by a kill command (goes into the kill buffer). */
  killed?: string;
  /** The replaced range in the OLD value and its replacement text, when the value changed. */
  range?: { from: number; to: number; text: string };
}

const isWs = (c: string) => /\s/.test(c);
const isWordCh = (c: string) => /[\p{L}\p{N}_]/u.test(c);

/** Start of the whitespace-delimited word before `pos` (readline unix-word-rubout). */
export function unixWordStart(v: string, pos: number): number {
  let i = pos;
  while (i > 0 && isWs(v[i - 1]!)) i--;
  while (i > 0 && !isWs(v[i - 1]!)) i--;
  return i;
}

/** Start of the alphanumeric word before `pos` (readline backward-word). */
export function wordStart(v: string, pos: number): number {
  let i = pos;
  while (i > 0 && !isWordCh(v[i - 1]!)) i--;
  while (i > 0 && isWordCh(v[i - 1]!)) i--;
  return i;
}

/** End of the alphanumeric word at/after `pos` (readline forward-word). */
export function wordEnd(v: string, pos: number): number {
  let i = pos;
  while (i < v.length && !isWordCh(v[i]!)) i++;
  while (i < v.length && isWordCh(v[i]!)) i++;
  return i;
}

/** Index of the first char of the line containing `pos`. */
export function lineStart(v: string, pos: number): number {
  return v.lastIndexOf('\n', pos - 1) + 1;
}

/** Index of the end (before the newline, or value end) of the line containing `pos`. */
export function lineEnd(v: string, pos: number): number {
  const i = v.indexOf('\n', pos);
  return i < 0 ? v.length : i;
}

/**
 * Is `pos` inside a fenced code block (``` or ~~~, up to 3 spaces of indent) that is still open at that point?
 * The caret's own line counts up to the caret, so right after typing "```ts" the caret is inside.
 */
export function inOpenFence(v: string, pos: number): boolean {
  let open: { ch: string; len: number } | null = null;
  for (const line of v.slice(0, pos).split('\n')) {
    const m = /^ {0,3}(`{3,}|~{3,})(.*)$/.exec(line);
    if (!m) continue;
    const ch = m[1]![0]!, len = m[1]!.length;
    if (!open) {
      // A backtick opener's info string cannot contain backticks (CommonMark).
      if (ch === '`' && m[2]!.includes('`')) continue;
      open = { ch, len };
    } else if (ch === open.ch && len >= open.len && !m[2]!.trim()) {
      open = null;
    }
  }
  return open !== null;
}

function replace(v: string, from: number, to: number, text: string, caret: number, killed?: string): LineEdit {
  return { value: v.slice(0, from) + text + v.slice(to), caret, killed, range: { from, to, text } };
}

function move(v: string, caret: number): LineEdit {
  return { value: v, caret };
}

/**
 * Apply one line-edit operation. `kill` is the current kill buffer (used by yank). Returns null when the operation
 * does nothing here (e.g. nothing to delete) so the caller can leave the event alone.
 */
export function applyLineOp(op: LineOp, v: string, selStart: number, selEnd: number, kill = ''): LineEdit | null {
  const a = Math.min(selStart, selEnd);
  const b = Math.max(selStart, selEnd);
  const hasSel = a !== b;
  const pos = selEnd; // caret end of the selection
  const del = (from: number, to: number, keep: boolean): LineEdit | null =>
    from === to ? null : replace(v, from, to, '', from, keep ? v.slice(from, to) : undefined);
  switch (op) {
    case 'wordRubout': return hasSel ? del(a, b, true) : del(unixWordStart(v, a), a, true);
    case 'killToStart': return hasSel ? del(a, b, true) : del(lineStart(v, a), a, true);
    case 'killToEnd': {
      if (hasSel) return del(a, b, true);
      const e = lineEnd(v, a);
      return del(a, e === a && v[a] === '\n' ? a + 1 : e, true);
    }
    case 'killWordForward': return hasSel ? del(a, b, true) : del(a, wordEnd(v, a), true);
    case 'yank': return kill ? replace(v, a, b, kill, a + kill.length) : null;
    case 'wordBack': return move(v, wordStart(v, hasSel ? a : pos));
    case 'wordForward': return move(v, wordEnd(v, hasSel ? b : pos));
    case 'lineStart': return move(v, lineStart(v, pos));
    case 'lineEnd': return move(v, lineEnd(v, pos));
    case 'charBack': return move(v, hasSel ? a : Math.max(0, pos - 1));
    case 'charForward': return move(v, hasSel ? b : Math.min(v.length, pos + 1));
    case 'deleteForward': return hasSel ? del(a, b, false) : del(a, Math.min(v.length, a + 1), false);
    case 'deleteBack': return hasSel ? del(a, b, false) : del(Math.max(0, a - 1), a, false);
    case 'lineUp': {
      const ls = lineStart(v, pos);
      if (ls === 0) return null;
      const col = pos - ls;
      const ps = lineStart(v, ls - 1);
      return move(v, Math.min(ps + col, ls - 1));
    }
    case 'lineDown': {
      const le = lineEnd(v, pos);
      if (le >= v.length) return null;
      const col = pos - lineStart(v, pos);
      const ns = le + 1;
      return move(v, Math.min(ns + col, lineEnd(v, ns)));
    }
  }
}

export interface KeyInfo {
  key: string;
  code?: string;
  ctrlKey?: boolean;
  metaKey?: boolean;
  altKey?: boolean;
  shiftKey?: boolean;
}

/** Control keys (real Control only) -> op. Cocoa already implements the second group natively on macOS. */
const CTRL_ALWAYS: Record<string, LineOp> = { w: 'wordRubout', u: 'killToStart', k: 'killToEnd', y: 'yank' };
const CTRL_NON_MAC: Record<string, LineOp> = {
  a: 'lineStart', e: 'lineEnd', b: 'charBack', f: 'charForward', d: 'deleteForward', h: 'deleteBack',
};
const CTRL_MULTILINE_NON_MAC: Record<string, LineOp> = { p: 'lineUp', n: 'lineDown' };
const ALT: Record<string, LineOp> = { KeyB: 'wordBack', KeyF: 'wordForward', KeyD: 'killWordForward' };

/** Every letter a real Control press of which must never reach the app's global shortcuts while typing. */
export const CTRL_TEXT_KEYS = 'wukyaebfdhpn';

/** True for the real Control key (not Cmd, not Alt). */
export function isRealCtrl(e: KeyInfo): boolean {
  return !!e.ctrlKey && !e.metaKey && !e.altKey;
}

/** Does the app's global handler need to stay out of this keypress because it is a text-field editing key? */
export function isTextFieldCtrlKey(e: KeyInfo): boolean {
  return isRealCtrl(e) && e.key.length === 1 && CTRL_TEXT_KEYS.includes(e.key.toLowerCase());
}

/** Map a key event to a line op, or null. `mac` leaves Cocoa-native keys alone; `multiline` enables ctrl-p/n. */
export function opForKey(e: KeyInfo, mac: boolean, multiline: boolean): LineOp | null {
  if (e.shiftKey) return null;
  if (isRealCtrl(e)) {
    const k = e.key.toLowerCase();
    if (CTRL_ALWAYS[k]) return CTRL_ALWAYS[k]!;
    if (!mac) return CTRL_NON_MAC[k] ?? (multiline ? CTRL_MULTILINE_NON_MAC[k] : undefined) ?? null;
    return null;
  }
  if (e.altKey && !e.ctrlKey && !e.metaKey && e.code && ALT[e.code]) return ALT[e.code]!;
  return null;
}

// ---- DOM side ----

let killBuffer = '';
export const getKillBuffer = () => killBuffer;
export const setKillBuffer = (s: string) => { killBuffer = s; };

export function isMac(): boolean {
  if (typeof navigator === 'undefined') return false;
  return /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent || '');
}

const TEXT_TYPES = new Set(['', 'text', 'search', 'url', 'email', 'tel', 'password']);

export function isLineEditable(t: EventTarget | null): t is HTMLInputElement | HTMLTextAreaElement {
  const el = t as HTMLElement | null;
  if (!el?.tagName) return false;
  let ok = false;
  if (el.tagName === 'TEXTAREA') ok = true;
  else if (el.tagName === 'INPUT') ok = TEXT_TYPES.has((el as HTMLInputElement).type);
  if (!ok) return false;
  const f = el as HTMLInputElement | HTMLTextAreaElement;
  return !f.readOnly && !f.disabled && !f.closest('[data-no-lineedit]');
}

/** Apply an edit to the field through execCommand (keeps native undo and fires `input`), falling back to setRangeText. */
export function commitEdit(el: HTMLInputElement | HTMLTextAreaElement, edit: LineEdit): void {
  const r = edit.range;
  if (r) {
    el.setSelectionRange(r.from, r.to);
    let ok = false;
    try {
      ok = r.text === '' ? document.execCommand('delete') : document.execCommand('insertText', false, r.text);
    } catch { ok = false; }
    if (!ok || el.value !== edit.value) {
      el.value = edit.value;
      el.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: r.text === '' ? 'deleteContentBackward' : 'insertText', data: r.text || null }));
    }
  }
  el.setSelectionRange(edit.caret, edit.caret);
}

function onKeydown(e: KeyboardEvent) {
  if (e.isComposing || e.defaultPrevented || !isLineEditable(e.target)) return;
  const el = e.target;
  const op = opForKey(e, isMac(), el.tagName === 'TEXTAREA');
  if (!op) return;
  const edit = applyLineOp(op, el.value, el.selectionStart ?? 0, el.selectionEnd ?? 0, killBuffer);
  // Swallow the key even when it is a no-op (ctrl-w at column 0) so nothing global reacts to it.
  e.preventDefault();
  e.stopPropagation();
  if (!edit) return;
  if (edit.killed !== undefined) killBuffer = edit.killed;
  commitEdit(el, edit);
}

/** Install the document-level handler once. Opt a field out with `data-no-lineedit` on it or an ancestor. Returns an uninstaller. */
export function installLineEdit(doc: Document = document): () => void {
  doc.addEventListener('keydown', onKeydown, true);
  return () => doc.removeEventListener('keydown', onKeydown, true);
}
