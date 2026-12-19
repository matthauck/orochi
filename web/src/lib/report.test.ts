import { describe, expect, it } from 'vitest';
import { CHOICE_KEY, awaitsYou, composeResponses, awaitingCount, keyHints, proposedCount, choiceLabel, navOrder, parseRef, pendingCount, refLabel, sections } from './report';
import { DEFAULT_BINDINGS } from './keymap';
import { REGISTRY } from './commands';
import type { ReportItem } from './types';

let n = 0;
const item = (o: Partial<ReportItem>): ReportItem => ({
  id: `I${++n}`, task_id: 'T', kind: 'review', status: 'fixed', title: 't', detail: null, severity: null, refs: [],
  superseded_by: null, source: null, response: null, created_at: String(n).padStart(4, '0'), updated_at: '0', ...o,
});

describe('report sections', () => {
  it('puts what awaits the user first and folds away what is done', () => {
    const a = item({ title: 'minor fixed' });
    const b = item({ title: 'important', severity: 'important' });
    const c = item({ title: 'proposed', status: 'proposed' });
    const d = item({ kind: 'decision', status: 'settled', title: 'old' });
    const e = item({ kind: 'decision', status: 'superseded', title: 'gone' });
    const f = item({ kind: 'decision', status: 'assumed', title: 'your call' });
    const g = item({ kind: 'follow_up', status: 'open' });
    const h = item({ kind: 'follow_up', status: 'dismissed' });
    const s = sections([a, b, c, d, e, f, g, h]);
    expect(s.review.map((i) => i.title)).toEqual(['proposed', 'important', 'minor fixed']);
    expect(s.decisions.map((i) => i.title)).toEqual(['your call', 'old']);
    expect(s.superseded).toEqual([e]);
    expect(s.followUps).toEqual([g]);
    expect(s.closed).toEqual([h]);
    expect(navOrder(s, { superseded: false, closed: false }).map((i) => i.id)).toEqual([f, d, c, b, a, g].map((i) => i.id));
    expect(navOrder(s, { superseded: true, closed: true })).toHaveLength(8);
  });

  it('counts proposed and assumed items until answered, and pending answers until sent', () => {
    const held = item({ status: 'proposed' });
    const answered = item({ status: 'assumed', response: { choice: 'accept', note: null, at: '1', sent_at: null } });
    const sent = item({ response: { choice: 'fix', note: null, at: '1', sent_at: '2' } });
    const linked = item({ status: 'proposed', source: { task_id: 'S', item_id: 'X', title: 'sub' } });
    const all = [held, answered, sent, linked];
    expect(awaitingCount(all)).toBe(1);
    expect(proposedCount(all)).toBe(1);
    expect(awaitingCount([item({ status: 'assumed' }), held])).toBe(2);
    expect(proposedCount([item({ status: 'assumed' }), held])).toBe(1);
    expect(pendingCount(all)).toBe(1);
    expect(awaitsYou(linked)).toBe(false);
  });
});

describe('refs', () => {
  it('parses paths with optional lines', () => {
    expect(parseRef('src/a.rs:12-20')).toEqual({ path: 'src/a.rs', line: 12, end: 20 });
    expect(parseRef('src/a.rs:7')).toEqual({ path: 'src/a.rs', line: 7, end: null });
    expect(parseRef('docs/x.md')).toEqual({ path: 'docs/x.md', line: null, end: null });
    expect(refLabel('crates/core/src/a.rs:12-20')).toBe('a.rs:12–20');
  });
});

describe('composeResponses', () => {
  it('matches the daemon format', () => {
    const it1 = item({ id: 'I1', title: 'Rename foo', response: { choice: 'decline', note: ' keep the old name ', at: '1', sent_at: null } });
    const it2 = item({ id: 'I2', kind: 'decision', status: 'assumed', title: 'Use a table', response: { choice: 'accept', note: null, at: '1', sent_at: null } });
    const m = composeResponses([it1, it2]);
    expect(m).toContain('- review [r:I1] "Rename foo" (fixed): leave it (decline). keep the old name');
    expect(m).toContain('- decision [r:I2] "Use a table" (assumed): accept\n');
    const it3 = item({ id: 'I3', status: 'proposed', title: 'Split it', response: { choice: 'accept', note: null, at: '1', sent_at: null } });
    expect(composeResponses([it3])).toContain('"Split it" (proposed): accept: go ahead as proposed\n');
    expect(choiceLabel(it3, 'accept')).toBe('Go ahead');
    expect(choiceLabel(it2, 'accept')).toBe('Accept');
  });
});

describe('report key hints', () => {
  // Every key the hint line shows must be bound in the report scope (or be the global j / k) to a command
  // the Report tab handles, so no advertised key is dead.
  const reportKeys = new Map(DEFAULT_BINDINGS.filter((b) => b.scope === 'report').map((b) => [b.keys, b.command]));
  const tokenOf: Record<string, string> = { '↵': 'enter', 'ctrl ↵': 'ctrl-enter' };
  const keysOf = (it: ReportItem | undefined, sendable = false) => keyHints(it, sendable).flatMap((h) => h.keys);

  it('only lists keys that are bound on the Report tab', () => {
    const all = [
      item({ kind: 'review', status: 'proposed', refs: ['a.rs:1'] }),
      item({ kind: 'review', status: 'fixed', response: { choice: 'fix', note: null, at: '0', sent_at: null } }),
      item({ kind: 'decision', status: 'proposed' }),
      item({ kind: 'follow_up', status: 'open' }),
      item({ kind: 'follow_up', status: 'dismissed' }),
      item({ kind: 'decision', status: 'settled', source: { task_id: 'K', item_id: 'X', title: 'kid' } }),
      undefined,
    ];
    for (const it of all) {
      for (const k of keysOf(it, true)) {
        const cmd = reportKeys.get(tokenOf[k] ?? k);
        expect(cmd, `${k} on ${it?.kind}/${it?.status}`).toMatch(/^report\./);
        expect(REGISTRY.has(cmd!), cmd).toBe(true);
      }
    }
  });

  it('shows each kind the keys it takes: c comments on every item', () => {
    expect(keysOf(item({ kind: 'review', status: 'proposed' }))).toEqual(['j', 'k', '↵', 'a', 'f', 'd', 'e', 'c']);
    expect(keysOf(item({ kind: 'decision', status: 'proposed', refs: ['x.rs'] }))).toEqual(['j', 'k', '↵', 'a', 'e', 'c', 'o']);
    expect(keysOf(item({ kind: 'follow_up', status: 'open' }))).toEqual(['j', 'k', '↵', 't', 'd', 'c']);
    expect(keysOf(item({ kind: 'follow_up', status: 'done' }))).toEqual(['j', 'k', '↵', 'c']);
    expect(keysOf(item({ kind: 'decision', status: 'proposed', source: { task_id: 'K', item_id: 'X', title: 'kid' } }))).toEqual(['j', 'k', '↵', 'o', 'c']);
    expect(keysOf(item({ kind: 'review', response: { choice: 'accept', note: null, at: '0', sent_at: null } }))).toContain('u');
    expect(keysOf(undefined, true)).toEqual(['j', 'k', '↵', 'ctrl ↵']);
  });

  it('gives each response its own key, with c left for comments', () => {
    expect(CHOICE_KEY).toEqual({ accept: 'a', fix: 'f', decline: 'd', change: 'e' });
    expect(reportKeys.get('c')).toBe('report.comment');
    expect(reportKeys.get('e')).toBe('report.change');
  });
});
