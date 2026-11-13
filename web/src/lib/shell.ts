// `!` shell commands: a message starting with `!` runs the rest in the task's worktree
// (POST /api/tasks/:id/shell) instead of going to the agent. The run is a `shell_run`
// transcript entry; the agent never sees it unless the user sends it ("Send to agent").
// Mirrors `orochi_core::shell` (send text, live chunk handling) so the TUI and web agree.

import { nextPasteId, placeholder, type Pastes } from './pastes';
import type { TranscriptEntry } from './types';

export type ShellRunEntry = Extract<TranscriptEntry, { type: 'shell_run' }>;
export type ShellStatus = ShellRunEntry['status'];

/** Output the daemon keeps by default; clients cap live output at about this too. */
export const SHELL_OUTPUT_LIMIT = 256 * 1024;

/** The command when `text` is a `!` command (leading whitespace allowed), else null. A bare
 *  `!` is a shell command with nothing to run yet (empty string). */
export function shellCommand(text: string): string | null {
  const t = text.trimStart();
  return t.startsWith('!') ? t.slice(1).trim() : null;
}

export const isShellText = (text: string) => shellCommand(text) !== null;

const enc = new TextEncoder();
const utf8Len = (s: string) => enc.encode(s).length;

export function omittedMarker(n: number): string {
  return `\n… ${n} bytes omitted …\n`;
}

const MARKER_RE = /\n… (\d+) bytes omitted …\n/g;

/** Bytes of real output in `s` (its UTF-8 length minus omitted markers). */
function realBytes(s: string): number {
  let n = utf8Len(s);
  for (const m of s.matchAll(MARKER_RE)) n -= utf8Len(m[0]);
  return n;
}

/** Apply a live `shell_output` chunk (mutates `e`): append when it continues the output, skip a
 *  chunk already seen, mark a gap; keep `output` within about twice `limit` characters. */
export function applyShellChunk(
  e: ShellRunEntry,
  ev: { offset: number; data: string; output_bytes: number },
  limit = SHELL_OUTPUT_LIMIT,
): void {
  if (e.status !== 'running' || ev.output_bytes <= e.output_bytes || ev.offset < e.output_bytes) return;
  const gap = ev.offset - e.output_bytes;
  if (gap > 0) {
    e.output += omittedMarker(gap);
    e.omitted_bytes += gap;
  }
  e.output += ev.data;
  e.output_bytes = ev.output_bytes;
  if (e.output.length > limit * 2) {
    const half = Math.max(1, Math.floor(limit / 2));
    const first = e.output.indexOf('\n… ');
    const headEnd = first >= 0 && first <= half ? first : half;
    const tailStart = e.output.length - half;
    if (tailStart > headEnd) {
      e.omitted_bytes += realBytes(e.output.slice(headEnd, tailStart));
      e.output = e.output.slice(0, headEnd) + omittedMarker(e.omitted_bytes) + e.output.slice(tailStart);
    }
  }
}

/** How a run ended, for humans: `exit 0`, `exit 3`, `signal 9`, `killed`, `timed out`, `running`. */
export function shellStatusText(e: Pick<ShellRunEntry, 'status' | 'exit_code' | 'signal'>): string {
  switch (e.status) {
    case 'running':
      return 'running';
    case 'killed':
      return 'killed';
    case 'timed_out':
      return 'timed out';
    case 'exited':
      return e.exit_code != null ? `exit ${e.exit_code}` : e.signal != null ? `signal ${e.signal}` : 'exited';
  }
}

/** A run that did not end with exit 0. */
export const shellFailed = (e: ShellRunEntry) => e.status !== 'running' && !(e.status === 'exited' && e.exit_code === 0);

/** What "Send to agent" puts in the message (same as `orochi_core::shell::send_text`): a fenced
 *  block with `$ <command>`, the output and how it ended. */
export function shellSendText(e: Pick<ShellRunEntry, 'command' | 'output' | 'status' | 'exit_code' | 'signal'>): string {
  const body = e.output.replace(/[\r\n]+$/, '');
  let longest = 0;
  for (const m of (body + '\n' + e.command).matchAll(/`+/g)) longest = Math.max(longest, m[0].length);
  const fence = '`'.repeat(Math.max(3, longest + 1));
  return `${fence}console\n$ ${e.command}\n${body ? body + '\n' : ''}[${shellStatusText(e)}]\n${fence}`;
}

/** Placeholder label of a run sent to the composer. */
export const SHELL_PASTE_LABEL = 'Shell output';

/** The latest finished run of a transcript (for the "send last shell output" command). */
export function lastFinishedRun(entries: readonly TranscriptEntry[] | undefined): ShellRunEntry | null {
  for (let i = (entries?.length ?? 0) - 1; i >= 0; i--) {
    const e = entries![i];
    if (e.type === 'shell_run' && e.status !== 'running') return e;
  }
  return null;
}

/** Runs still going. */
export function runningRuns(entries: readonly TranscriptEntry[] | undefined): ShellRunEntry[] {
  return (entries ?? []).filter((e): e is ShellRunEntry => e.type === 'shell_run' && e.status === 'running');
}

/** Attach a run's send text to a draft as a collapsed `[Shell output #n +k lines]` block on its
 *  own line (expanded to the text when the message is sent, like a large paste). */
export function attachToDraft(draft: string, pastes: Pastes, body: string): { text: string; pastes: Pastes } {
  const n = nextPasteId(draft, pastes);
  const sep = !draft || draft.endsWith('\n') ? '' : '\n';
  return { text: draft + sep + placeholder(n, body, SHELL_PASTE_LABEL) + '\n', pastes: { ...pastes, [n]: body } };
}

/** The command of a pasted block that is a sent shell run (`shellSendText`), else null. */
export function sentShellCommand(text: string): string | null {
  const m = /^(`{3,})console\n\$ ([^\n]*)\n/.exec(text);
  return m ? m[2] : null;
}
