// Output of the agent's background jobs, as the daemon reads it from the file claude names (docs/api.md:
// `background_output` events, `GET /api/tasks/:id/activity/:subwork_id/output` for the tail).
import { omittedMarker } from './shell';

export interface BgOutput {
  /** Byte offset of the first byte `text` holds (the output before it was not loaded). */
  start: number;
  /** Bytes of output up to the end of `text`. */
  bytes: number;
  text: string;
}

/** Characters kept per job; older output is dropped (newest kept). */
export const BG_OUTPUT_LIMIT = 200_000;

export const bgKey = (taskId: string, id: string) => `${taskId}|${id}`;

function capped(o: BgOutput, limit: number): BgOutput {
  if (o.text.length <= limit * 1.5) return o;
  const cut = o.text.length - limit;
  const nl = o.text.indexOf('\n', cut);
  const from = nl >= 0 && nl - cut < 200 ? nl + 1 : cut;
  const dropped = new TextEncoder().encode(o.text.slice(0, from)).length;
  return { start: o.start + dropped, bytes: o.bytes, text: o.text.slice(from) };
}

/** Apply a live chunk: append when it continues `cur`, skip one already seen, mark a gap. */
export function applyBgChunk(cur: BgOutput | undefined, ev: { offset: number; data: string; output_bytes: number }, limit = BG_OUTPUT_LIMIT): BgOutput {
  if (!cur) return capped({ start: ev.offset, bytes: ev.output_bytes, text: ev.data }, limit);
  if (ev.output_bytes <= cur.bytes || ev.offset < cur.bytes) return cur;
  const gap = ev.offset - cur.bytes;
  return capped({ start: cur.start, bytes: ev.output_bytes, text: cur.text + (gap > 0 ? omittedMarker(gap) : '') + ev.data }, limit);
}

/** Merge the fetched tail with what live chunks already gave: the longer, newer one wins, and live output
 *  that started after the tail's start gets the tail's earlier part in front. */
export function mergeBgTail(cur: BgOutput | undefined, t: { offset: number; data: string; output_bytes: number }, limit = BG_OUTPUT_LIMIT): BgOutput {
  const fetched: BgOutput = { start: t.offset, bytes: t.output_bytes, text: t.data };
  if (!cur || t.output_bytes >= cur.bytes) return capped(fetched, limit);
  if (cur.start <= t.offset || cur.start > t.output_bytes) return cur;
  const head = new TextDecoder().decode(new TextEncoder().encode(t.data).slice(0, cur.start - t.offset));
  return capped({ start: t.offset, bytes: cur.bytes, text: head + cur.text }, limit);
}

/** The last non-blank line, for a one-line glimpse of a running job. */
export function lastLine(o: BgOutput | undefined): string {
  if (!o) return '';
  const lines = o.text.split('\n');
  for (let i = lines.length - 1; i >= 0; i--) {
    // Progress bars redraw with \r: the latest redraw is what a terminal would show.
    const l = (lines[i].split('\r').findLast((p) => p.trim()) ?? '').trim();
    if (l) return l;
  }
  return '';
}
