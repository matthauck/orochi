// Who the "Find person" palette scope lists: everyone the client already knows about, ranked.

import type { Person, PersonTag, PrDetailView, PrView } from './types';

export interface PersonRow {
  login: string;
  tags: PersonTag[];
  /** Why they are listed: `author`, `reviewer`, `requested`, `commenter` (de-duplicated, in that order). */
  roles: string[];
  /** Frequency x recency; higher first. */
  score: number;
}

const ROLE_ORDER = ['author', 'requested', 'reviewer', 'commenter'];
const TAG_BONUS: Record<PersonTag, number> = { priority: 12, watch: 8, mute: 2 };
const DAY = 86_400_000;

/**
 * Collect people from PR authors, review-state signals (approvals / changes requested), and, for PRs whose
 * detail is cached, requested reviewers, reviews and comment authors, plus everyone tagged
 * (watch/mute/priority). Deduped by lower-cased login; ranked by how often and how recently they show up.
 * (No API exposes assignees or team membership to the client, so those cannot be listed.)
 */
export function collectPeople(
  prs: Record<string, PrView>,
  details: Record<string, PrDetailView>,
  tagged: readonly Person[],
  now = Date.now(),
): PersonRow[] {
  const acc = new Map<string, { weight: number; latest: number; roles: Set<string> }>();
  const hit = (login: string | null | undefined, role: string, w: number, at: string | null | undefined) => {
    const l = (login ?? '').trim().replace(/^@/, '').toLowerCase();
    if (!l || l.endsWith('[bot]')) return;
    const e = acc.get(l) ?? { weight: 0, latest: 0, roles: new Set<string>() };
    e.weight += w;
    const t = at ? Date.parse(at) : NaN;
    if (!Number.isNaN(t) && t > e.latest) e.latest = t;
    e.roles.add(role);
    acc.set(l, e);
  };
  for (const p of Object.values(prs)) {
    hit(p.author, 'author', 3, p.last_activity);
    for (const a of p.signals?.approvals ?? []) hit(a, 'reviewer', 2, p.last_activity);
    for (const a of p.signals?.changes_requested_by ?? []) hit(a, 'reviewer', 2, p.last_activity);
  }
  for (const d of Object.values(details)) {
    for (const r of d.detail?.requested_reviewers ?? []) hit(r, 'requested', 2, d.last_activity);
    for (const r of d.detail?.reviews ?? []) hit(r.author, 'reviewer', 2, r.submitted_at ?? d.last_activity);
    for (const c of d.detail?.comments ?? []) hit(c.author, 'commenter', 1, c.created_at);
    for (const th of d.detail?.threads ?? []) for (const c of th.comments) hit(c.author, 'commenter', 1, c.created_at);
  }
  const tagsOf = new Map(tagged.map((p) => [p.login.toLowerCase(), p.tags]));
  for (const [login, tags] of tagsOf) if (tags.length) hit(login, 'tagged', 0, null);
  const rows: PersonRow[] = [];
  for (const [login, e] of acc) {
    const tags = tagsOf.get(login) ?? [];
    const ageDays = e.latest ? Math.max(0, now - e.latest) / DAY : 365;
    const recency = 4 * Math.pow(0.5, ageDays / 14);
    const bonus = tags.reduce((n, t) => n + (TAG_BONUS[t] ?? 0), 0);
    rows.push({
      login,
      tags,
      roles: ROLE_ORDER.filter((r) => e.roles.has(r)),
      score: e.weight + recency + bonus,
    });
  }
  return rows.sort((a, b) => b.score - a.score || (a.login < b.login ? -1 : 1));
}
