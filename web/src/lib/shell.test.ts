import { describe, expect, it } from 'vitest';
import {
  applyShellChunk,
  attachToDraft,
  lastFinishedRun,
  omittedMarker,
  runningRuns,
  sentShellCommand,
  shellCommand,
  shellFailed,
  shellSendText,
  shellStatusText,
  type ShellRunEntry,
} from './shell';
import { expandPastesWithSpans, splitPasted } from './pastes';
import { applyEvent, emptyState } from './reduce';
import type { TranscriptEntry } from './types';

function run(over: Partial<ShellRunEntry> = {}): ShellRunEntry {
  return {
    seq: 3, task_id: 'T', session_id: null, ts: '2026-01-01T00:00:00Z', type: 'shell_run', run_id: 'R1',
    command: 'echo hi', cwd: '/w', status: 'running', started_at: '2026-01-01T00:00:00Z', finished_at: null,
    exit_code: null, signal: null, output: '', output_bytes: 0, omitted_bytes: 0, ...over,
  } as ShellRunEntry;
}

describe('shellCommand', () => {
  it('detects a leading !', () => {
    expect(shellCommand('!ls -la')).toBe('ls -la');
    expect(shellCommand('  ! git status ')).toBe('git status');
    expect(shellCommand('!')).toBe('');
    expect(shellCommand('hello !ls')).toBeNull();
    expect(shellCommand('')).toBeNull();
  });
});

describe('send text', () => {
  it('fences the command, output and status like orochi_core::shell::send_text', () => {
    const r = run({ command: 'echo hi; echo err >&2; exit 3', output: 'hi\nerr\n', status: 'exited', exit_code: 3 });
    expect(shellSendText(r)).toBe('```console\n$ echo hi; echo err >&2; exit 3\nhi\nerr\n[exit 3]\n```');
    expect(shellSendText({ ...r, output: 'a ```` b', status: 'timed_out' })).toBe('`````console\n$ echo hi; echo err >&2; exit 3\na ```` b\n[timed out]\n`````');
    expect(shellSendText({ ...r, output: '', status: 'killed' })).toBe('```console\n$ echo hi; echo err >&2; exit 3\n[killed]\n```');
    expect(sentShellCommand(shellSendText(r))).toBe('echo hi; echo err >&2; exit 3');
    expect(sentShellCommand('```\nnot a run\n```')).toBeNull();
  });

  it('status text and failure', () => {
    expect(shellStatusText(run())).toBe('running');
    expect(shellStatusText(run({ status: 'exited', exit_code: 0 }))).toBe('exit 0');
    expect(shellStatusText(run({ status: 'exited', signal: 9 }))).toBe('signal 9');
    expect(shellFailed(run({ status: 'exited', exit_code: 0 }))).toBe(false);
    expect(shellFailed(run({ status: 'exited', exit_code: 1 }))).toBe(true);
    expect(shellFailed(run({ status: 'killed' }))).toBe(true);
    expect(shellFailed(run())).toBe(false);
  });

  it('attaches to a draft as a collapsed block that expands when sent', () => {
    const body = shellSendText(run({ output: 'a\nb\n', status: 'exited', exit_code: 0 }));
    const d = attachToDraft('look at this', { 1: 'x' }, body);
    expect(d.text).toBe('look at this\n[Shell output #2 +5 lines]\n');
    const { text, spans } = expandPastesWithSpans(d.text, d.pastes);
    expect(text).toBe(`look at this\n${body}\n`);
    expect(splitPasted(text, spans).filter((p) => p.pasted).map((p) => p.text)).toEqual([body]);
    expect(attachToDraft('', {}, 'x').text).toBe('[Shell output #1]\n');
  });
});

describe('live output', () => {
  it('appends, skips duplicates and marks gaps', () => {
    const r = run({ output: 'ab', output_bytes: 2 });
    applyShellChunk(r, { offset: 0, data: 'ab', output_bytes: 2 });
    expect(r.output).toBe('ab');
    applyShellChunk(r, { offset: 2, data: 'cé', output_bytes: 5 });
    expect([r.output, r.output_bytes]).toEqual(['abcé', 5]);
    applyShellChunk(r, { offset: 10, data: 'xy', output_bytes: 12 });
    expect(r.output).toBe(`abcé${omittedMarker(5)}xy`);
    expect(r.omitted_bytes).toBe(5);
    r.status = 'exited';
    applyShellChunk(r, { offset: 12, data: 'zz', output_bytes: 14 });
    expect(r.output_bytes).toBe(12);
  });

  it('keeps the head and the tail', () => {
    const r = run();
    let off = 0;
    for (let i = 0; i < 50; i++) {
      applyShellChunk(r, { offset: off, data: '0123456789', output_bytes: off + 10 }, 20);
      off += 10;
    }
    expect(r.output.startsWith('0123456789')).toBe(true);
    expect(r.output.endsWith('789')).toBe(true);
    expect(r.output.length).toBeLessThanOrEqual(80);
    const shown = new TextEncoder().encode(r.output).length - new TextEncoder().encode(omittedMarker(r.omitted_bytes)).length;
    expect(shown + r.omitted_bytes).toBe(500);
  });

  it('is applied by the reducer to the entry with that seq', () => {
    const s = emptyState();
    s.transcripts.T = [run() as TranscriptEntry];
    applyEvent(s, { type: 'shell_output', task_id: 'T', seq: 3, run_id: 'R1', offset: 0, data: 'hi\n', output_bytes: 3 });
    expect((s.transcripts.T[0] as ShellRunEntry).output).toBe('hi\n');
    // Unknown task / seq: ignored.
    applyEvent(s, { type: 'shell_output', task_id: 'X', seq: 3, run_id: 'R1', offset: 0, data: 'hi\n', output_bytes: 3 });
    applyEvent(s, { type: 'shell_output', task_id: 'T', seq: 9, run_id: 'R9', offset: 0, data: 'hi\n', output_bytes: 3 });
  });

  it('finds the last finished and the running runs', () => {
    const a = run({ seq: 1, run_id: 'A', status: 'exited', exit_code: 0 });
    const b = run({ seq: 2, run_id: 'B' });
    expect(lastFinishedRun([a, b])?.run_id).toBe('A');
    expect(runningRuns([a, b]).map((r) => r.run_id)).toEqual(['B']);
    expect(lastFinishedRun(undefined)).toBeNull();
  });
});
