// Large pastes in the message box collapse into a `[Pasted text #1 +11 lines]` placeholder (like
// the claude CLI); the placeholder is expanded back to the pasted text when the message is sent,
// so the agent gets exactly what was pasted. A placeholder the user edits stops matching and is
// sent as typed.

/** A paste collapses when it has more than this many lines... */
export const PASTE_MAX_LINES = 10;
/** ...or more than this many characters. */
export const PASTE_MAX_CHARS = 1500;

export type Pastes = Record<number, string>;

/** Newlines in `s` (what the CLI counts as "+N lines"). */
export function lineBreaks(s: string): number {
  return (s.match(/\r\n|\r|\n/g) ?? []).length;
}

export function shouldCollapse(s: string): boolean {
  return lineBreaks(s) > PASTE_MAX_LINES || s.length > PASTE_MAX_CHARS;
}

/** `label` "Shell output" marks a shell run attached with "Send to agent" (same mechanics). */
export function placeholder(id: number, text: string, label = 'Pasted text'): string {
  const n = lineBreaks(text);
  return n ? `[${label} #${id} +${n} lines]` : `[${label} #${id}]`;
}

const RE = /\[(?:Pasted text|Shell output) #(\d+)(?: \+\d+ lines)?\]/g;

/** A range of a message in code points (what the daemon stores as `pasted`). */
export interface TextSpan {
  start: number;
  len: number;
}

const cpLen = (s: string) => {
  let n = 0;
  for (const _ of s) n++;
  return n;
};

/** Replace every placeholder whose id is in `pastes` with its text; `spans` are where the
 *  pasted texts ended up (code points, in order). */
export function expandPastesWithSpans(text: string, pastes: Pastes): { text: string; spans: TextSpan[] } {
  let out = '';
  let outLen = 0;
  let last = 0;
  const spans: TextSpan[] = [];
  for (const m of text.matchAll(RE)) {
    const body = pastes[Number(m[1])];
    if (body === undefined || !body) continue;
    const before = text.slice(last, m.index);
    out += before;
    outLen += cpLen(before);
    const len = cpLen(body);
    spans.push({ start: outLen, len });
    out += body;
    outLen += len;
    last = m.index! + m[0].length;
  }
  out += text.slice(last);
  return { text: out, spans };
}

/** Replace every placeholder whose id is in `pastes` with its text. */
export function expandPastes(text: string, pastes: Pastes): string {
  return expandPastesWithSpans(text, pastes).text;
}

export type PastePart = { pasted: false; text: string } | { pasted: true; text: string; lines: number };

/** Split a sent message into typed and pasted parts by its `pasted` spans (code points). Spans
 *  that do not fit are ignored. */
export function splitPasted(text: string, spans: readonly TextSpan[] | undefined): PastePart[] {
  if (!spans?.length) return [{ pasted: false, text }];
  const cps = Array.from(text);
  const out: PastePart[] = [];
  let pos = 0;
  for (const s of [...spans].sort((a, b) => a.start - b.start)) {
    if (s.len <= 0 || s.start < pos || s.start + s.len > cps.length) continue;
    if (s.start > pos) out.push({ pasted: false, text: cps.slice(pos, s.start).join('') });
    const body = cps.slice(s.start, s.start + s.len).join('');
    out.push({ pasted: true, text: body, lines: lineBreaks(body) });
    pos = s.start + s.len;
  }
  if (pos < cps.length) out.push({ pasted: false, text: cps.slice(pos).join('') });
  return out;
}

/** Fence lines (```lang / ```) right around a pasted part: the user wrapped the paste in a
 *  code block. */
const FENCE_TAIL = /(?:^|\n) {0,3}```[^`\n]*\n?$/;
const FENCE_HEAD = /^\n? {0,3}```[ \t]*(?:\n|$)/;

/** `splitPasted` for display: a pasted block sits on its own line, so the newlines around it
 *  and fences typed around it are dropped from the neighbouring typed parts (empty ones go). */
export function displayParts(text: string, spans: readonly TextSpan[] | undefined): PastePart[] {
  const parts = splitPasted(text, spans);
  const out: PastePart[] = [];
  parts.forEach((p, k) => {
    if (p.pasted) return out.push(p);
    let t = p.text;
    if (parts[k + 1]?.pasted) t = t.replace(FENCE_TAIL, '').replace(/\n+$/, '');
    if (parts[k - 1]?.pasted) t = t.replace(FENCE_HEAD, '').replace(/^\n+/, '');
    if (t.trim()) out.push({ pasted: false, text: t });
  });
  return out;
}

/** `text.trim()` with `spans` moved and clipped to match (spans left empty are dropped). */
export function trimWithSpans(text: string, spans: readonly TextSpan[]): { text: string; spans: TextSpan[] } {
  const t = text.trim();
  if (!spans.length) return { text: t, spans: [] };
  const lead = cpLen(text.slice(0, text.length - text.trimStart().length));
  const n = cpLen(t);
  const out: TextSpan[] = [];
  for (const s of spans) {
    const a = Math.max(0, s.start - lead);
    const b = Math.min(n, s.start + s.len - lead);
    if (b > a) out.push({ start: a, len: b - a });
  }
  return { text: t, spans: out };
}

/** Next free id: one more than any used in `pastes` or still in the text. */
export function nextPasteId(text: string, pastes: Pastes): number {
  let max = 0;
  for (const k of Object.keys(pastes)) max = Math.max(max, Number(k));
  for (const m of text.matchAll(RE)) max = Math.max(max, Number(m[1]));
  return max + 1;
}

/** Only the pastes still referenced by `text` (for saving drafts). */
export function livePastes(text: string, pastes: Pastes): Pastes {
  const out: Pastes = {};
  for (const m of text.matchAll(RE)) {
    const id = Number(m[1]);
    if (pastes[id] !== undefined) out[id] = pastes[id];
  }
  return out;
}
