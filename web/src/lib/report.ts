// The task report (docs/report.md): grouping, counts and labels for the Report tab.

import type { ReportChoice, ReportItem, ReportKind, ReportStatus } from './types';

export const KIND_LABEL: Record<ReportKind, string> = { decision: 'Decisions', review: 'Review', follow_up: 'Follow-ups' };

export const STATUS_LABEL: Record<ReportStatus, string> = {
  fixed: 'Fixed', declined: 'Declined', proposed: 'Proposed', assumed: 'Assumed', settled: 'Settled', superseded: 'Superseded',
  open: 'Open', done: 'Done', dismissed: 'Dismissed',
};

/** The responses an item of this kind takes, in button order (follow-ups take none: their status is the user's). */
export const CHOICES: Record<ReportKind, ReportChoice[]> = { review: ['accept', 'fix', 'decline'], decision: ['accept', 'change'], follow_up: [] };

export const CHOICE_LABEL: Record<ReportChoice, string> = { accept: 'Accept', fix: 'Fix it', decline: 'Leave it', change: 'Change…' };
/** The Report tab key for each response (keymap.ts `report.*`); `change` is `e`, since `c` comments. */
export const CHOICE_KEY: Record<ReportChoice, string> = { accept: 'a', fix: 'f', decline: 'd', change: 'e' };

export interface KeyHint {
  keys: string[];
  label: string;
}

/**
 * The key hints under the report: only keys that do something on the selected item (`it`), so none is
 * advertised that the item ignores. `sendable`: something waits to be sent (ctrl-enter).
 */
export function keyHints(it: ReportItem | undefined, sendable: boolean): KeyHint[] {
  const h: KeyHint[] = [{ keys: ['j', 'k'], label: 'move' }, { keys: ['↵'], label: 'open' }];
  if (it) {
    if (it.source) {
      h.push({ keys: ['o'], label: 'open subtask' });
    } else if (it.kind === 'follow_up') {
      if (it.status === 'open') h.push({ keys: ['t'], label: 'task' }, { keys: ['d'], label: 'dismiss' });
      else if (it.status === 'dismissed') h.push({ keys: ['d'], label: 'reopen' });
    } else {
      for (const c of CHOICES[it.kind]) h.push({ keys: [CHOICE_KEY[c]], label: c === 'change' ? 'change' : c === 'decline' ? 'leave' : c });
      if (it.kind === 'review') h.push({ keys: ['e'], label: 'note' });
      if (isPending(it)) h.push({ keys: ['u'], label: 'clear' });
    }
    h.push({ keys: ['c'], label: 'comment' });
    if (!it.source && it.refs.length) h.push({ keys: ['o'], label: 'open ref' });
  }
  if (sendable) h.push({ keys: ['ctrl ↵'], label: 'send' });
  return h;
}

/** How a chosen response reads on the row. */
export const CHOSEN_LABEL: Record<ReportChoice, string> = { accept: 'Accepted', fix: 'Fix it', decline: 'Leave it', change: 'Change' };

/** The tag on an unanswered item of the user's own: a proposal waits for an answer; an assumption is done and wants a check. */
export const ASK_LABEL: Partial<Record<ReportStatus, string>> = { proposed: 'Waits on you', assumed: 'Check it' };

/** How a response reads, on its button or its row: accepting a proposal tells the agent to go ahead. */
export const choiceLabel = (it: ReportItem, c: ReportChoice, chosen = false) =>
  c === 'accept' && it.status === 'proposed' ? 'Go ahead' : (chosen ? CHOSEN_LABEL : CHOICE_LABEL)[c];

/** Proposed (not done) or assumed (done on a guess): the statuses that ask for the user's view. */
export const asksUser = (it: ReportItem) => it.status === 'proposed' || it.status === 'assumed';

/** A user response that has not gone to the agent yet. */
export const isPending = (it: ReportItem) => !!it.response && !it.response.sent_at;
/** Asks for the user's view and is not answered yet (own items only: a linked row is answered in its subtask). */
export const awaitsYou = (it: ReportItem) => asksUser(it) && !it.source && !it.response;

export const awaitingCount = (items: readonly ReportItem[]) => items.filter(awaitsYou).length;
/** Unanswered proposals: work the agent left undone until the user answers. */
export const proposedCount = (items: readonly ReportItem[]) => items.filter((i) => awaitsYou(i) && i.status === 'proposed').length;
export const pendingCount = (items: readonly ReportItem[]) => items.filter(isPending).length;

export interface ReportSections {
  /** Unanswered proposals, then unanswered assumptions, then the rest; oldest first within each. */
  decisions: ReportItem[];
  superseded: ReportItem[];
  /** Unanswered proposals, then unanswered assumptions, then answered ones, then important, then the rest. */
  review: ReportItem[];
  /** Open follow-ups, oldest first. */
  followUps: ReportItem[];
  /** Done and dismissed follow-ups. */
  closed: ReportItem[];
}

const rank = (it: ReportItem) =>
  awaitsYou(it) ? (it.status === 'proposed' ? 0 : 1) : asksUser(it) ? 2 : it.severity === 'important' ? 3 : 4;
const byRank = (a: ReportItem, b: ReportItem) => rank(a) - rank(b);

/** `items` ascending by created_at (as the store keeps them); the sort is stable, so ties keep that order. */
export function sections(items: readonly ReportItem[]): ReportSections {
  const of = (k: ReportKind) => items.filter((i) => i.kind === k);
  return {
    decisions: of('decision').filter((i) => i.status !== 'superseded').sort(byRank),
    superseded: of('decision').filter((i) => i.status === 'superseded'),
    review: of('review').sort(byRank),
    followUps: of('follow_up').filter((i) => i.status === 'open'),
    closed: of('follow_up').filter((i) => i.status !== 'open'),
  };
}

/** The items in display order, for keyboard movement (collapsed groups left out). */
export function navOrder(s: ReportSections, open: { superseded: boolean; closed: boolean }): ReportItem[] {
  return [...s.decisions, ...(open.superseded ? s.superseded : []), ...s.review, ...s.followUps, ...(open.closed ? s.closed : [])];
}

/** `path`, `path:12` or `path:12-20`. */
export function parseRef(ref: string): { path: string; line: number | null; end: number | null } {
  const m = /^(.*?):(\d+)(?:-(\d+))?$/.exec(ref.trim());
  if (!m) return { path: ref.trim(), line: null, end: null };
  return { path: m[1], line: Number(m[2]), end: m[3] ? Number(m[3]) : null };
}

/** The last path segment of a ref, with its line: what fits on a chip. */
export function refLabel(ref: string): string {
  const r = parseRef(ref);
  const name = r.path.split('/').pop() || r.path;
  return r.line == null ? name : `${name}:${r.line}${r.end != null ? `–${r.end}` : ''}`;
}

/** Port of `orochi_core::report::compose_responses` (the mock backend's send). */
export function composeResponses(items: readonly ReportItem[]): string {
  let out = '[report: responses from the user]\n';
  for (const it of items) {
    const r = it.response;
    if (!r) continue;
    const what =
      r.choice === 'accept' ? (it.status === 'proposed' ? 'accept: go ahead as proposed' : 'accept') : r.choice === 'fix' ? 'fix it' : r.choice === 'decline' ? 'leave it (decline)' : 'change it';
    out += `\n- ${it.kind.replace('_', '-')} [r:${it.id}] ${JSON.stringify(it.title)} (${it.status}): ${what}`;
    const note = r.note?.trim();
    if (note) out += `. ${note}`;
  }
  return out + '\n\nAct on these, then update each item with the report tool (status, and a detail if it helps).';
}
