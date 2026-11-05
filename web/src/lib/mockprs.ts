// Mock M3 backend: PRs, people tags, snooze, ignoring report, forge status (docs/api-m3.md).

import type { Api } from './api';
import { ApiError } from './api';
import { compareInbox, GROUP_ORDER } from './lists';
import { isSnoozed } from './snooze';
import type {
  ForgeStatus, InboxItem, InboxReason, OrchEvent, PersonTag, PrDetail, PrDetailView, PrEvent, PrRef, PrView,
  Repo, SnoozeBody, TaskKind, TaskView,
} from './types';

const ago = (s: number) => new Date(Date.now() - s * 1000).toISOString();
const now = () => new Date().toISOString();
const H = 3600;
const D = 86400;

type Base = Omit<PrView, 'author_tags' | 'group' | 'unseen' | 'snoozed' | 'task_ids' | 'repo_id'>;
interface MockPr {
  v: Base;
  detail: PrDetail;
  events: PrEvent[];
}

export interface MockPrDeps {
  emit(e: OrchEvent): void;
  repos: Repo[];
  tasks: Record<string, TaskView>;
  /** Creates + registers a task linked to a PR; returns it (already emitted). */
  startTask(kind: TaskKind, title: string, repoId: string, prNumber: number, prompt: string): TaskView;
}

function checks(passed: number, failed: number, pending: number, names: string[] = []) {
  const total = passed + failed + pending;
  return {
    total, passed, failed, pending, failed_names: names,
    conclusion: (total === 0 ? 'none' : failed ? 'failure' : pending ? 'pending' : 'success') as 'none' | 'pending' | 'success' | 'failure',
  };
}

function seed(): MockPr[] {
  const mk = (
    owner: string, repo: string, number: number, title: string, author: string, over: Partial<Base> = {},
    d: Partial<PrDetail> = {},
  ): MockPr => {
    const v: Base = {
      forge: 'github', owner, repo, number, title, author, my_role: 'watching', state: 'open', draft: false,
      review_state: 'none', ci_state: 'success', review_requested: false,
      html_url: `https://github.com/${owner}/${repo}/pull/${number}`,
      head_sha: Math.random().toString(16).slice(2, 9), head_ref: `${author}/${title.toLowerCase().replace(/[^a-z0-9]+/g, '-').slice(0, 24)}`, base_ref: 'main',
      last_activity: ago(2 * H), attention_since: null, last_seen: null, snoozed_until: null, snooze_until_activity: false,
      ...over,
    };
    const detail: PrDetail = {
      pr: { owner, repo, number }, title, body: `${title}.\n\n- changes the retry path\n- adds \`tests\`\n\nCloses #${number - 3}.`, author, state: v.state, draft: v.draft,
      mergeable: true, mergeable_state: 'clean', head_sha: v.head_sha, head_ref: v.head_ref, base_ref: v.base_ref,
      updated_at: v.last_activity, html_url: v.html_url, requested_reviewers: v.review_requested ? ['mhauck'] : [], requested_teams: [],
      reviews: [], threads: [], comments: [], checks: checks(3, 0, 0), ...d,
    };
    return { v, detail, events: [] };
  };
  const ev = (id: number, kind: string, secs: number, extra: Record<string, unknown> = {}): PrEvent => ({
    id, at: ago(secs), kind, event: { type: kind, ...extra },
  });

  const p482 = mk('acme', 'webapp', 482, 'Docs: API examples for tasks endpoint', 'mhauck', {
    my_role: 'author', review_state: 'changes_requested', attention_since: ago(50 * 60), last_activity: ago(50 * 60),
  }, {
    reviews: [
      { id: 1, author: 'bob', state: 'changes_requested', body: 'Thanks! Two nits on the curl examples, see the threads.', submitted_at: ago(50 * 60), commit_id: 'abc1234' },
      { id: 2, author: 'carol', state: 'approved', body: '', submitted_at: ago(5 * H), commit_id: 'abc1234' },
    ],
    threads: [
      { id: 'PRRT_1', path: 'docs/api.md', line: 214, is_resolved: false, is_outdated: false, comments: [
        { id: 9, author: 'bob', body: 'This example drops the `Authorization` header. Add it so copy/paste works.', created_at: ago(50 * 60), review_id: 1 },
        { id: 10, author: 'mhauck', body: 'Good catch, fixing.', created_at: ago(40 * 60), review_id: 1 },
      ] },
      { id: 'PRRT_2', path: 'docs/api.md', line: 230, is_resolved: true, is_outdated: true, comments: [
        { id: 11, author: 'bob', body: 'Typo: "retreive".', created_at: ago(2 * H), review_id: 1 },
      ] },
    ],
    comments: [{ id: 5, author: 'carol', body: 'Looks great to me. Waiting on bob.', created_at: ago(5 * H) }],
  });
  p482.events = [ev(3, 'review_submitted', 50 * 60, { state: 'changes_requested', author: 'bob', review_id: 1 }), ev(2, 'comment_added', 5 * H), ev(1, 'review_submitted', 5 * H, { state: 'approved', author: 'carol' })];

  const p77 = mk('mhauck', 'orch', 77, 'Scheduler: wait_idle helper for tests', 'mhauck', {
    my_role: 'author', ci_state: 'failure', attention_since: ago(2 * H), last_activity: ago(2 * H),
  }, { checks: checks(4, 2, 1, ['ci / test (ubuntu)', 'ci / clippy']) });
  p77.events = [ev(1, 'checks_completed', 2 * H, { conclusion: 'failure' })];

  const p501 = mk('acme', 'webapp', 501, 'Add retry to uploader', 'alice', {
    review_requested: true, attention_since: ago(2 * D), last_activity: ago(3 * H), ci_state: 'pending', my_role: 'reviewer',
  }, { checks: checks(5, 0, 2), requested_reviewers: ['mhauck'], mergeable_state: 'blocked' });
  p501.events = [ev(1, 'review_requested', 2 * D, { reviewer: 'mhauck' })];

  const p88 = mk('acme', 'infra', 88, 'Bump terraform aws provider to 5.x', 'bob', {
    review_requested: true, attention_since: ago(5 * D), last_activity: ago(5 * D), my_role: 'reviewer',
  }, { requested_reviewers: ['mhauck'] });
  const p497 = mk('acme', 'webapp', 497, 'Refactor session store', 'carol', {
    review_requested: true, attention_since: ago(1 * D + 3 * H), last_activity: ago(8 * H), my_role: 'reviewer',
  }, { requested_reviewers: ['mhauck'], checks: checks(6, 0, 0) });
  const p3 = mk('vendor', 'sdk', 3, 'Support custom CA bundles', 'alice', {
    review_requested: true, attention_since: ago(9 * D), last_activity: ago(9 * D), my_role: 'reviewer',
  }, { requested_reviewers: ['mhauck'] });
  const p510 = mk('acme', 'webapp', 510, 'Experiment: edge cache for static assets', 'dana', {
    last_activity: ago(3 * H), draft: true, ci_state: 'failure',
  }, { draft: true, checks: checks(2, 1, 0, ['ci / e2e']), comments: [{ id: 21, author: 'dana', body: 'WIP, feedback on the approach welcome.', created_at: ago(3 * H) }] });
  p510.events = [ev(1, 'pushed_to_pr', 3 * H)];
  const p12 = mk('other', 'lib', 12, 'Typo fixes in README', 'erin', { last_activity: ago(6 * H) });
  const p90 = mk('acme', 'infra', 90, 'Rotate deploy keys', 'frank', {
    review_requested: true, attention_since: ago(3 * D), last_activity: ago(3 * D), my_role: 'reviewer',
    snoozed_until: new Date(Date.now() + 20 * H * 1000).toISOString(),
  }, { requested_reviewers: ['mhauck'] });
  const p455 = mk('acme', 'webapp', 455, 'Remove legacy feature flags', 'mhauck', {
    my_role: 'author', state: 'merged', last_activity: ago(4 * D), review_state: 'approved',
  }, { state: 'merged' });
  return [p482, p77, p501, p88, p497, p3, p510, p12, p90, p455];
}

export function createMockPrs(deps: MockPrDeps): Partial<Api> & { inboxItems(): InboxItem[] } {
  const prs = seed();
  const people = new Map<string, PersonTag[]>([['alice', ['watch', 'priority']], ['dana', ['watch']], ['erin', ['mute']]]);
  const forge: ForgeStatus = {
    id: 'github', kind: 'github', host: 'github.com', enabled: true, me: 'mhauck', interval_secs: 60, polling: false,
    last_poll_at: ago(42), last_poll_ok: true, last_error: null, last_poll_ms: 812, next_poll_at: new Date(Date.now() + 18_000).toISOString(),
    rate_limit: { limit: 5000, remaining: 4890, reset: new Date(Date.now() + 40 * 60_000).toISOString() }, pr_count: 9,
    poll_errors: [{ pr: 'vendor/sdk#3', message: '403 Resource protected by organization SAML enforcement' }],
  };

  const same = (a: PrRef, b: PrRef) =>
    a.forge === b.forge && a.owner.toLowerCase() === b.owner.toLowerCase() && a.repo.toLowerCase() === b.repo.toLowerCase() && a.number === b.number;
  const find = (r: PrRef) => {
    const p = prs.find((x) => same(x.v, r));
    if (!p) throw new ApiError(404, 'not_found', `PR ${r.owner}/${r.repo}#${r.number} not found`);
    return p;
  };
  const repoOf = (v: PrRef) => deps.repos.find((r) => r.full_name?.toLowerCase() === `${v.owner}/${v.repo}`.toLowerCase());
  const tagsOf = (login: string) => people.get(login.toLowerCase()) ?? [];

  function groupOf(v: Base, tags: PersonTag[]): PrView['group'] {
    if (v.state !== 'open') return null;
    const unseen = !v.last_seen || v.last_seen < v.last_activity;
    if (v.my_role === 'author') return v.attention_since && (!v.last_seen || v.last_seen < v.attention_since) ? 'my_prs' : null;
    if (v.review_requested) return 'review_requests';
    if (tags.includes('watch') && !tags.includes('mute') && unseen) return 'watching';
    return null;
  }
  function view(p: MockPr): PrView {
    const tags = tagsOf(p.v.author);
    return {
      ...p.v,
      repo_id: repoOf(p.v)?.id ?? null,
      author_tags: [...tags],
      group: groupOf(p.v, tags),
      unseen: !p.v.last_seen || p.v.last_seen < p.v.last_activity,
      snoozed: isSnoozed(p.v),
      task_ids: Object.values(deps.tasks)
        .filter((t) => !t.done_at && t.pr_number === p.v.number && repoOf(p.v)?.id === t.repo_id)
        .map((t) => t.id),
    };
  }
  const emitPr = (p: MockPr) => {
    deps.emit({ type: 'pr_updated', pr: view(p) });
    deps.emit({ type: 'inbox_changed' });
  };
  function validateSnooze(b: SnoozeBody) {
    if (b.until && Date.parse(b.until) <= Date.now()) throw new ApiError(400, 'bad_request', '`until` must be in the future');
    if (!b.until && !b.until_activity) throw new ApiError(400, 'bad_request', 'need `until` or `until_activity`');
  }
  function reasonOf(v: PrView): InboxReason {
    if (v.group === 'review_requests') return 'review_requested';
    if (v.group === 'watching') return 'new_activity';
    if (v.review_state === 'changes_requested') return 'changes_requested';
    if (v.ci_state === 'failure') return 'ci_failed';
    if (v.review_state === 'approved') return 'approved';
    return 'activity';
  }

  function inboxItems(): InboxItem[] {
    const out: InboxItem[] = [];
    for (const p of prs) {
      const v = view(p);
      if (!v.group || v.snoozed) continue;
      const since = v.group === 'watching' ? v.last_activity : (v.attention_since ?? v.last_activity);
      out.push({
        id: `pr-${v.owner}-${v.repo}-${v.number}`,
        kind: v.group === 'my_prs' ? 'pr_activity' : v.group === 'review_requests' ? 'review_request' : 'watching',
        task_id: null, permission_id: null, title: v.title, since, snoozed_until: null, group: v.group,
        pr: { forge: v.forge, owner: v.owner, repo: v.repo, number: v.number },
        author: v.author, author_tags: v.author_tags, reason: reasonOf(v),
      });
    }
    return out.sort((a, b) => {
      const ga = GROUP_ORDER.indexOf(a.group!);
      const gb = GROUP_ORDER.indexOf(b.group!);
      return ga !== gb ? ga - gb : compareInbox(a.group!, a, b);
    });
  }

  const api: Partial<Api> = {
    async listPrs(q = {}) {
      return prs
        .map(view)
        .filter((v) => {
          const st = q.state ?? 'open';
          return (st === 'all' || v.state === st) && (!q.group || v.group === q.group) && (!q.role || v.my_role === q.role)
            && (!q.forge || v.forge === q.forge) && (!q.repo_id || v.repo_id === q.repo_id)
            && (!q.author || v.author.toLowerCase() === q.author.toLowerCase())
            && (q.snoozed !== 'exclude' || !v.snoozed) && (q.snoozed !== 'only' || v.snoozed);
        })
        .sort((a, b) => (a.last_activity < b.last_activity ? 1 : -1));
    },
    async getPr(r) {
      const p = find(r);
      return { ...view(p), detail: structuredClone(p.detail), events: structuredClone(p.events) } as PrDetailView;
    },
    async prSeen(r) {
      const p = find(r);
      p.v.last_seen = now();
      emitPr(p);
      return view(p);
    },
    async prSnooze(r, b) {
      validateSnooze(b);
      const p = find(r);
      p.v.snoozed_until = b.until ?? null;
      p.v.snooze_until_activity = !!b.until_activity;
      emitPr(p);
      return view(p);
    },
    async prUnsnooze(r) {
      const p = find(r);
      p.v.snoozed_until = null;
      p.v.snooze_until_activity = false;
      emitPr(p);
      return view(p);
    },
    async prTask(r, req) {
      if (req.kind !== 'review' && req.kind !== 'work') throw new ApiError(400, 'bad_request', 'kind must be review or work');
      const p = find(r);
      const repo = repoOf(p.v);
      if (!repo) throw new ApiError(409, 'conflict', `no registered repo matches ${p.v.owner}/${p.v.repo}; register it first`);
      const dup = Object.values(deps.tasks).find((t) => !t.done_at && t.pr_number === p.v.number && t.repo_id === repo.id && t.kind === req.kind);
      if (dup) throw new ApiError(409, 'conflict', `task ${dup.id} already covers this PR`);
      const title = req.kind === 'review' ? `Review ${p.v.owner}/${p.v.repo}#${p.v.number}: ${p.v.title}` : `PR ${p.v.owner}/${p.v.repo}#${p.v.number}: ${p.v.title}`;
      const prompt = req.prompt || (req.kind === 'review'
        ? `Review PR #${p.v.number} (${p.v.title}) against ${p.v.base_ref}. Produce review findings; do not modify files or post anything.`
        : `Continue work on PR #${p.v.number} and address review feedback.`);
      const t = deps.startTask(req.kind, title, repo.id, p.v.number, prompt);
      emitPr(p);
      return t;
    },
    async listPeople() {
      return [...people.entries()].filter(([, t]) => t.length).map(([login, tags]) => ({ login, tags: [...tags] })).sort((a, b) => (a.login < b.login ? -1 : 1));
    },
    async setPerson(login, tags) {
      const bad = tags.find((t) => !['watch', 'mute', 'priority'].includes(t));
      if (bad) throw new ApiError(400, 'bad_request', `unknown tag ${bad}`);
      const l = login.toLowerCase();
      const uniq = [...new Set(tags)];
      if (uniq.length) people.set(l, uniq);
      else people.delete(l);
      for (const p of prs) if (p.v.author.toLowerCase() === l) deps.emit({ type: 'pr_updated', pr: view(p) });
      deps.emit({ type: 'inbox_changed' });
      return { login: l, tags: uniq };
    },
    async ignoring() {
      return prs
        .map((p) => ({ p, v: view(p) }))
        .filter(({ p, v }) => v.state === 'open' && v.review_requested && (!p.v.last_seen || p.v.last_seen < (p.v.attention_since ?? p.v.last_activity)))
        .map(({ p, v }) => {
          const since = p.v.attention_since ?? p.v.last_activity;
          return { pr: v, requested_since: since, age_secs: Math.floor((Date.now() - Date.parse(since)) / 1000) };
        })
        .sort((a, b) => (a.requested_since < b.requested_since ? -1 : 1));
    },
    async forgeStatus() {
      return [structuredClone(forge)];
    },
    async forgePoll(id) {
      if (id && id !== forge.id) throw new ApiError(404, 'not_found', `forge ${id} not found`);
      forge.polling = true;
      deps.emit({ type: 'forge_status', status: structuredClone(forge) });
      await new Promise((res) => setTimeout(res, 600));
      forge.polling = false;
      forge.last_poll_at = now();
      forge.last_poll_ms = 400 + Math.floor(Math.random() * 600);
      forge.next_poll_at = new Date(Date.now() + 60_000).toISOString();
      forge.rate_limit!.remaining -= 7;
      deps.emit({ type: 'forge_status', status: structuredClone(forge) });
      return [structuredClone(forge)];
    },
  };
  return Object.assign(api, { inboxItems });
}
