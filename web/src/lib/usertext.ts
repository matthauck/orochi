// User message text: split out ``` fenced code blocks so the transcript can show them as code.
// Everything else stays plain text (no markdown: what the user typed is shown as typed).

export type UserPart = { kind: 'text'; text: string } | { kind: 'code'; lang: string; code: string };

/** A fence opens at the start of a line (up to 3 spaces of indent) with ``` and an optional
 *  info string, and closes at a line that is only ``` (or at the end of the text). */
export function splitFences(src: string): UserPart[] {
  const out: UserPart[] = [];
  const lines = src.split('\n');
  let text: string[] = [];
  const flushText = () => {
    if (text.length) out.push({ kind: 'text', text: text.join('\n') });
    text = [];
  };
  for (let i = 0; i < lines.length; i++) {
    const open = /^ {0,3}```\s*([^`\s]*)[^`]*$/.exec(lines[i]);
    if (!open) {
      text.push(lines[i]);
      continue;
    }
    const body: string[] = [];
    let j = i + 1;
    while (j < lines.length && !/^ {0,3}```\s*$/.test(lines[j])) body.push(lines[j++]);
    flushText();
    out.push({ kind: 'code', lang: open[1], code: body.join('\n') });
    i = j; // the closing fence (or past the end)
  }
  flushText();
  // A fence with nothing inside shows as an empty bar; drop it. This also covers fences typed
  // around a collapsed paste, which end up apart from the pasted text.
  for (let k = out.length - 1; k >= 0; k--) {
    const p = out[k];
    if (p.kind === 'code' && !p.code.trim()) out.splice(k, 1);
  }
  // Blank lines around a block are spacing the block already gives.
  const trimmed: UserPart[] = [];
  out.forEach((p, k) => {
    if (p.kind === 'code') return trimmed.push(p);
    let t = p.text;
    if (out[k - 1]?.kind === 'code') t = t.replace(/^\n+/, '');
    if (out[k + 1]?.kind === 'code') t = t.replace(/\n+$/, '');
    if (t.trim()) trimmed.push({ kind: 'text', text: t });
  });
  return trimmed;
}
