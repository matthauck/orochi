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

/**
 * `after` for an incremental transcript refresh: normally just before the last entry we have, but
 * from before the oldest message still shown as queued. Delivery and withdrawal update that older
 * entry in place, so a missed event (a dropped event stream) would otherwise leave it queued.
 */
export function refreshAfter(entries: readonly TranscriptEntry[]): number {
  let after = Math.max(0, (entries[entries.length - 1]?.seq ?? 1) - 1);
  for (const e of entries) {
    if (e.type === 'user_message' && e.queued && !e.withdrawn) {
      after = Math.min(after, Math.max(0, e.seq - 1));
      break;
    }
  }
  return after;
}

/** Put restored texts after what is already in the box, separated by a blank line. */
export function appendRestored(current: string, texts: readonly string[]): string {
  const parts = [current.trimEnd(), ...texts.map((t) => t.trimEnd())].filter((p) => p.length > 0);
  return parts.join('\n\n');
}

/**
 * The text of the last user prompt when an interrupt left the agent without having answered it
 * (no assistant text after it), else null. Queued/withdrawn messages never count as "the last
 * prompt": they were not delivered. The agent did receive the prompt; this only lets the user
 * edit and resend it (Claude Code's "snap back").
 */
export function snapBackPrompt(entries: readonly TranscriptEntry[] | undefined): string | null {
  const list = entries ?? [];
  let last = -1;
  for (let i = list.length - 1; i >= 0; i--) {
    const e = list[i];
    if (e.type === 'user_message' && !e.queued && !e.withdrawn) {
      last = i;
      break;
    }
  }
  if (last < 0) return null;
  for (let i = last + 1; i < list.length; i++) {
    const e = list[i];
    // Any answer or action (a tool call may already have edited files) means it is too late to snap back.
    if ((e.type === 'assistant_text' && e.text.trim()) || e.type === 'tool_use') return null;
  }
  const first = list[last];
  if (first.type !== 'user_message' || !first.text.trim()) return null;
  return first.text;
}

/** Restored (held) texts, then the snapped-back prompt unless the box already contains it. */
export function restoreWithSnap(current: string, texts: readonly string[], snap: string | null): string {
  const next = appendRestored(current, texts);
  if (!snap || next.includes(snap.trim())) return next;
  return appendRestored(next, [snap]);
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
