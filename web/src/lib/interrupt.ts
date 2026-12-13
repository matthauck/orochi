// Pure helpers for interrupting the agent and taking back queued messages.
import type { AttachmentRef, TranscriptEntry } from './types';

export interface Restored {
  seq: number;
  text: string;
  attachments?: AttachmentRef[];
  /** Waiting for the usage window to reset (sent `at_reset`), not for the turn to end. */
  deliver_at?: string;
}

/** Messages sent while a turn runs that the daemon still holds (not delivered, not withdrawn), oldest first. */
export function queuedOf(entries: readonly TranscriptEntry[] | undefined): Restored[] {
  const out: Restored[] = [];
  for (const e of entries ?? []) {
    if (e.type === 'user_message' && e.queued && !e.withdrawn) out.push({ seq: e.seq, text: e.text, ...(e.attachments?.length ? { attachments: e.attachments } : {}), ...(e.deliver_at ? { deliver_at: e.deliver_at } : {}) });
  }
  return out;
}

/**
 * `after` for an incremental transcript refresh: normally just before the last entry we have, but
 * from before the oldest entry that may still change in place: a message shown as queued (delivery
 * and withdrawal update it), text still streaming, and the latest reply. A missed event (a dropped
 * event stream) would otherwise leave it stale: queued, or a truncated reply.
 */
export function refreshAfter(entries: readonly TranscriptEntry[]): number {
  let after = Math.max(0, (entries[entries.length - 1]?.seq ?? 1) - 1);
  const from = (seq: number) => (after = Math.min(after, Math.max(0, seq - 1)));
  let lastText = true;
  for (let i = entries.length - 1; i >= 0; i--) {
    const e = entries[i];
    // Entries that may still change: a message shown as queued, text still streaming, and the
    // latest reply (its `orochi-status:` line is stripped once more work follows).
    if (e.type === 'user_message' && e.queued && !e.withdrawn) from(e.seq);
    else if ((e.type === 'assistant_text' || e.type === 'thinking') && e.partial) from(e.seq);
    else if (e.type === 'assistant_text' && lastText) from(e.seq);
    if (e.type === 'assistant_text') lastText = false;
  }
  return after;
}

/** Put restored texts after what is already in the box, separated by a blank line. */
export function appendRestored(current: string, texts: readonly string[]): string {
  const parts = [current.trimEnd(), ...texts.map((t) => t.trimEnd())].filter((p) => p.length > 0);
  return parts.join('\n\n');
}

/** Detects the same key pressed twice within `windowMs` (a third press starts a new pair). */
export class DoubleKey {
  private last = 0;
  constructor(private readonly windowMs = 500) {}
  /** True when this press completes a pair. */
  hit(now: number): boolean {
    if (this.last && now - this.last <= this.windowMs) {
      this.last = 0;
      return true;
    }
    this.last = now;
    return false;
  }
  reset() {
    this.last = 0;
  }
}
