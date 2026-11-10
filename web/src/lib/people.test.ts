import { describe, expect, it } from 'vitest';
import { collectPeople } from './people';
import type { PrDetailView, PrView } from './types';

const NOW = Date.parse('2026-01-30T00:00:00Z');
const pr = (n: number, author: string, last: string, extra: Record<string, unknown> = {}) =>
  ({ owner: 'o', repo: 'r', number: n, author, last_activity: last, ...extra }) as unknown as PrView;
const detail = (p: PrView, d: Record<string, unknown>) => ({ ...p, detail: d }) as unknown as PrDetailView;

describe('collectPeople', () => {
  it('dedupes by login across sources and records roles', () => {
    const p1 = pr(1, 'Alice', '2026-01-29T00:00:00Z', { signals: { approvals: ['bob'], changes_requested_by: ['carol'] } });
    const rows = collectPeople(
      { a: p1 },
      { a: detail(p1, { requested_reviewers: ['dave'], reviews: [{ author: 'BOB', submitted_at: '2026-01-28T00:00:00Z' }], comments: [{ author: 'erin', created_at: '2026-01-27T00:00:00Z' }], threads: [{ comments: [{ author: 'frank', created_at: '2026-01-26T00:00:00Z' }] }] }) },
      [],
      NOW,
    );
    expect(rows.map((r) => r.login).sort()).toEqual(['alice', 'bob', 'carol', 'dave', 'erin', 'frank']);
    expect(rows.find((r) => r.login === 'bob')!.roles).toEqual(['reviewer']);
    expect(rows.find((r) => r.login === 'dave')!.roles).toEqual(['requested']);
    expect(rows.find((r) => r.login === 'erin')!.roles).toEqual(['commenter']);
  });
  it('includes tagged people with no PRs and ranks them up', () => {
    const rows = collectPeople({ a: pr(1, 'alice', '2026-01-29T00:00:00Z') }, {}, [{ login: 'zed', tags: ['priority'] }], NOW);
    expect(rows.map((r) => r.login)).toEqual(['zed', 'alice']);
    expect(rows[0].tags).toEqual(['priority']);
  });
  it('ranks frequent and recent people first', () => {
    const prs = {
      a: pr(1, 'old', '2025-06-01T00:00:00Z'),
      b: pr(2, 'busy', '2026-01-20T00:00:00Z'),
      c: pr(3, 'busy', '2026-01-21T00:00:00Z'),
      d: pr(4, 'fresh', '2026-01-29T00:00:00Z'),
    };
    expect(collectPeople(prs, {}, [], NOW).map((r) => r.login)).toEqual(['busy', 'fresh', 'old']);
  });
  it('skips bots and blank logins', () => {
    const rows = collectPeople({ a: pr(1, 'dependabot[bot]', '2026-01-29T00:00:00Z'), b: pr(2, '', '2026-01-29T00:00:00Z') }, {}, [], NOW);
    expect(rows).toEqual([]);
  });
});
