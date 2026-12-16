import { describe, expect, it } from 'vitest';
import { awaitsYou, composeResponses, heldCount, navOrder, parseRef, pendingCount, refLabel, sections } from './report';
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
    const c = item({ title: 'held', status: 'held' });
    const d = item({ kind: 'decision', status: 'settled', title: 'old' });
    const e = item({ kind: 'decision', status: 'superseded', title: 'gone' });
    const f = item({ kind: 'decision', status: 'held', title: 'your call' });
    const g = item({ kind: 'follow_up', status: 'open' });
    const h = item({ kind: 'follow_up', status: 'dismissed' });
    const s = sections([a, b, c, d, e, f, g, h]);
    expect(s.review.map((i) => i.title)).toEqual(['held', 'important', 'minor fixed']);
    expect(s.decisions.map((i) => i.title)).toEqual(['your call', 'old']);
    expect(s.superseded).toEqual([e]);
    expect(s.followUps).toEqual([g]);
    expect(s.closed).toEqual([h]);
    expect(navOrder(s, { superseded: false, closed: false }).map((i) => i.id)).toEqual([f, d, c, b, a, g].map((i) => i.id));
    expect(navOrder(s, { superseded: true, closed: true })).toHaveLength(8);
  });

  it('counts held items until answered, and pending answers until sent', () => {
    const held = item({ status: 'held' });
    const answered = item({ status: 'held', response: { choice: 'accept', note: null, at: '1', sent_at: null } });
    const sent = item({ response: { choice: 'fix', note: null, at: '1', sent_at: '2' } });
    const linked = item({ status: 'held', source: { task_id: 'S', item_id: 'X', title: 'sub' } });
    const all = [held, answered, sent, linked];
    expect(heldCount(all)).toBe(1);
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
    const it2 = item({ id: 'I2', kind: 'decision', status: 'held', title: 'Use a table', response: { choice: 'accept', note: null, at: '1', sent_at: null } });
    const m = composeResponses([it1, it2]);
    expect(m).toContain('- review "Rename foo" (fixed, id I1): leave it (decline). keep the old name');
    expect(m).toContain('- decision "Use a table" (held, id I2): accept\n');
  });
});
