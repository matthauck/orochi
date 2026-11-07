// Pure helpers for interrupting the agent and taking back queued messages.
import type { AttachmentRef, TranscriptEntry } from './types';

export interface Restored {
  seq: number;
  text: string;
  attachments?: AttachmentRef[];
}

/** Messages sent while a turn runs that the daemon still holds (not delivered, not withdrawn), oldest first. */
export function queuedOf(entries: readonly TranscriptEntry[] | undefined): Restored[] {
  const out: Restored[] = [];
  for (const e of entries ?? []) {
    if (e.type === 'user_message' && e.queued && !e.withdrawn) out.push({ seq: e.seq, text: e.text, ...(e.attachments?.length ? { attachments: e.attachments } : {}) });
  }
  return out;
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
