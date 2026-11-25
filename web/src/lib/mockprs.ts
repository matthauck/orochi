// Mock M3 backend: PRs, people tags, snooze, ignoring report, forge status (docs/api-m3.md).

import type { Api } from './api';
import { ApiError } from './api';
import { compareInbox, GROUP_ORDER } from './lists';
import { isSnoozed } from './snooze';
import { mockPrFiles } from './mockprfiles';
import { parsePrLink } from './prlink';
import { computeSignals } from './prsignals';
import type {
  ForgeEventItem, ForgeStatus, InboxItem, KeyStatus, InboxReason, OrochiEvent, PersonTag, PrCheckItem, PrDetail, PrDetailView, PrDiffResponse, PrEvent, PrRef, PrView,
  Repo, SnoozeBody, TaskKind, TaskView,
} from './types';

const ago = (s: number) => new Date(Date.now() - s * 1000).toISOString();
const now = () => new Date().toISOString();
const H = 3600;
const D = 86400;
/** Logins that share a team with the mock user. */
const MOCK_TEAMMATES = ['tina', 'bob'];

type Base = Omit<PrView, 'author_tags' | 'group' | 'unseen' | 'snoozed' | 'task_ids' | 'repo_id' | 'signals'>;
interface MockPr {
  v: Base;
  detail: PrDetail;
  events: PrEvent[];
}

export interface MockPrDeps {
  emit(e: OrochiEvent): void;
  repos: Repo[];
  tasks: Record<string, TaskView>;
  /** Creates + registers a task linked to a PR; returns it (already emitted). */
  startTask(kind: TaskKind, title: string, repoId: string, prNumber: number, prompt: string): TaskView;
}

function checks(passed: number, failed: number, pending: number, names: string[] = [], skipped = 0) {
  const total = passed + failed + pending + skipped;
  const urlFor = (n: string) => `https://ci.example.com/runs/${encodeURIComponent(n.replace(/\W+/g, '-'))}`;
  const items: PrCheckItem[] = [
    ...names.map((n, i): PrCheckItem => ({ name: n, status: 'failed', detail: i % 2 ? 'timed_out' : 'failure', url: urlFor(n) })),
    ...Array.from({ length: failed - names.length }, (_, i): PrCheckItem => ({ name: `ci / job-${i + 1}`, status: 'failed', detail: 'failure', url: null })),
    ...Array.from({ length: pending }, (_, i): PrCheckItem => ({ name: ['ci / e2e', 'deploy / preview', 'ci / bench'][i % 3], status: 'pending', detail: i ? 'queued' : 'in_progress', url: urlFor(`pending-${i}`) })),
    ...['build', 'ci / fmt', 'ci / clippy', 'ci / test (macos)', 'ci / docs', 'security / audit'].slice(0, passed).map((n): PrCheckItem => ({ name: n, status: 'passed', detail: 'success', url: urlFor(n) })),
    ...Array.from({ length: skipped }, (_, i): PrCheckItem => ({ name: `optional / lint-${i + 1}`, status: 'skipped', detail: 'skipped', url: null })),
  ];
  return {
    total, passed, failed, pending, failed_names: names, items,
    conclusion: (total === 0 ? 'none' : failed ? 'failure' : pending ? 'pending' : 'success') as 'none' | 'pending' | 'success' | 'failure',
  };
}

/** `n` conversation comments from a rotating cast, oldest first, ending `endAgo` seconds ago. */
function chatter(n: number, endAgo: number, startId = 100): PrDetail['comments'] {
  const who = ['carol', 'bob', 'alice', 'dave'];
  const text = [
    'Can we cover the timeout path with a test?',
    'I think this races with the **session reaper**. See `reap()`:\n\n```rust\nif idle > ttl { drop(session) }\n```',
    'Agreed, moving the lock above the check.',
    'LGTM overall. One question on naming.',
    'Rebased and re-ran; the flake is gone.',
    'Benchmarks attached: https://perf.example.com/run/881 (p99 down 12%).',
    '> can we drop the retry cap?\n\nNo, the cap protects the upstream.',
  ];
  return Array.from({ length: n }, (_, i) => ({
    id: startId + i, author: who[i % who.length], body: text[i % text.length], created_at: ago(endAgo + (n - 1 - i) * 1800),
  }));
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
      pr: { owner, repo, number }, title,
      body: `## Summary\n\n${title}.\n\n- changes the retry path\n- adds \`tests\` for the **timeout** case\n- [x] docs updated\n- [ ] follow-up for the CLI\n\n## Testing\n\n\`cargo test --workspace\` passes locally. See https://ci.example.com/dashboard for the run.\n\n<!-- Please do not delete the template below -->\n\nCloses #${number - 3}.`,
      author, state: v.state, draft: v.draft,
      mergeable: true, mergeable_state: 'clean', head_sha: v.head_sha, head_ref: v.head_ref, base_ref: v.base_ref,
      updated_at: v.last_activity, html_url: v.html_url, requested_reviewers: v.review_requested ? ['mhauck'] : [], requested_teams: [],
      labels: [], additions: 42, deletions: 9, changed_files: 3,
      reviews: [], threads: [], comments: [], checks: checks(3, 0, 0), ...d,
    };
    v.requested_teams = detail.requested_teams;
    return { v, detail, events: [] };
  };
  const ev = (id: number, kind: string, secs: number, extra: Record<string, unknown> = {}): PrEvent => ({
    id, at: ago(secs), kind, event: { type: kind, ...extra },
  });

  // Mine: changes requested, two threads (one resolved), a new comment since I last looked.
  const p482 = mk('acme', 'webapp', 482, 'Docs: API examples for tasks endpoint', 'mhauck', {
    my_role: 'author', review_state: 'changes_requested', attention_since: ago(50 * 60), last_activity: ago(20 * 60), last_seen: ago(3 * H),
  }, {
    labels: ['docs', 'api'], additions: 31, deletions: 12, changed_files: 2,
    reviews: [
      { id: 1, author: 'bob', state: 'changes_requested', body: 'Thanks! Two nits on the curl examples, see the threads.', submitted_at: ago(50 * 60), commit_id: 'abc1234' },
      { id: 2, author: 'carol', state: 'approved', body: '', submitted_at: ago(5 * H), commit_id: 'abc1234' },
    ],
    threads: [
      { id: 'PRRT_1', path: 'docs/api.md', line: 214, is_resolved: false, is_outdated: false, comments: [
        { id: 9, author: 'bob', body: 'This example drops the `Authorization` header. Add it so copy/paste works.', created_at: ago(50 * 60), review_id: 1 },
        { id: 10, author: 'mhauck', body: 'Good catch, fixing.', created_at: ago(40 * 60), review_id: 1 },
        { id: 12, author: 'bob', body: 'Thanks. Could you also show the `401` response?', created_at: ago(20 * 60), review_id: 1 },
      ] },
      { id: 'PRRT_2', path: 'docs/api.md', line: 230, is_resolved: true, is_outdated: true, comments: [
        { id: 11, author: 'bob', body: 'Typo: "retreive".', created_at: ago(2 * H), review_id: 1 },
      ] },
    ],
    comments: [{ id: 5, author: 'carol', body: 'Looks great to me. Waiting on bob.', created_at: ago(5 * H) }],
  });
  p482.events = [ev(3, 'review_submitted', 50 * 60, { state: 'changes_requested', author: 'bob', review_id: 1 }), ev(2, 'comment_added', 5 * H), ev(1, 'review_submitted', 5 * H, { state: 'approved', author: 'carol' })];

  // Mine: CI failing (several named checks), merge conflicts.
  const p77 = mk('mhauck', 'orochi', 77, 'Scheduler: wait_idle helper for tests', 'mhauck', {
    my_role: 'author', ci_state: 'failure', attention_since: ago(2 * H), last_activity: ago(2 * H),
  }, {
    labels: ['tests'], mergeable: false, mergeable_state: 'dirty', additions: 58, deletions: 21, changed_files: 2,
    checks: checks(3, 3, 1, ['ci / test (ubuntu)', 'ci / clippy', 'ci / e2e (timed out)'], 1),
  });
  p77.events = [ev(1, 'checks_completed', 2 * H, { conclusion: 'failure' })];

  // Mine: approved, green, mergeable -> ready to merge.
  const p512 = mk('mhauck', 'orochi', 512, 'Config: expand ~ in data_dir', 'mhauck', {
    my_role: 'author', review_state: 'approved', attention_since: ago(90 * 60), last_activity: ago(90 * 60),
  }, {
    labels: ['config'], additions: 76, deletions: 18, changed_files: 2, checks: checks(6, 0, 0),
    reviews: [
      { id: 21, author: 'bob', state: 'approved', body: 'Nice cleanup.', submitted_at: ago(90 * 60), commit_id: 'ff00aa1' },
      { id: 22, author: 'carol', state: 'approved', body: '', submitted_at: ago(3 * H), commit_id: 'ff00aa1' },
    ],
  });
  p512.events = [ev(1, 'review_submitted', 90 * 60, { state: 'approved', author: 'bob' })];

  // Mine: draft PR, CI still running.
  const p430 = mk('mhauck', 'orochi', 430, 'WIP: slot pool metrics', 'mhauck', {
    my_role: 'author', draft: true, ci_state: 'pending', last_activity: ago(6 * H), attention_since: ago(6 * H), last_seen: ago(5 * H),
  }, { draft: true, mergeable_state: 'draft', labels: ['wip'], checks: checks(2, 0, 2), comments: [{ id: 31, author: 'mhauck', body: 'Not ready, wiring the counters.', created_at: ago(6 * H) }] });

  // Review requested: big diff, many comments, CI pending, blocked.
  const p501 = mk('acme', 'webapp', 501, 'Add retry to uploader', 'alice', {
    review_requested: true, attention_since: ago(2 * D), last_activity: ago(3 * H), ci_state: 'pending', my_role: 'reviewer', last_seen: ago(2 * D),
  }, {
    labels: ['feature', 'needs-review', 'uploader'], additions: 2140, deletions: 388, changed_files: 44,
    checks: checks(4, 0, 2, [], 1), requested_reviewers: ['mhauck'], requested_teams: ['platform'], mergeable_state: 'blocked',
    body: '## Why\n\nUploads fail on flaky networks. This adds an exponential **backoff** with jitter.\n\n## What\n\n1. `RetryPolicy` with a cap\n2. wiring through `Uploader::send`\n3. metrics\n\n> Note: behind the `retry` flag until we have numbers.\n\n| flag | default |\n|---|---|\n| `retry.enabled` | `false` |\n| `retry.max` | `5` |\n\nBenchmarks: https://perf.example.com/run/880\n\n- [x] unit tests\n- [x] soak test\n- [ ] docs',
    reviews: [{ id: 41, author: 'carol', state: 'commented', body: 'Early look: overall shape is good, details inline.', submitted_at: ago(1 * D), commit_id: 'beef001' }],
    threads: [
      { id: 'PRRT_10', path: 'src/uploader/retry.rs', line: 29, is_resolved: false, is_outdated: false, comments: [
        { id: 51, author: 'carol', body: 'Should the jitter be full or equal? Full jitter spreads load better.', created_at: ago(1 * D), review_id: 41 },
      ] },
    ],
    comments: chatter(38, 3 * H),
  });
  p501.events = [ev(1, 'review_requested', 2 * D, { reviewer: 'mhauck' })];

  const p88 = mk('acme', 'infra', 88, 'Bump terraform aws provider to 5.x', 'bob', {
    review_requested: true, attention_since: ago(5 * D), last_activity: ago(5 * D), my_role: 'reviewer',
  }, { requested_reviewers: ['mhauck'], labels: ['terraform'], additions: 12, deletions: 12, changed_files: 3 });
  const p497 = mk('acme', 'webapp', 497, 'Refactor session store', 'carol', {
    review_requested: true, attention_since: ago(1 * D + 3 * H), last_activity: ago(8 * H), my_role: 'reviewer', review_state: 'approved',
  }, {
    requested_reviewers: ['mhauck'], checks: checks(6, 0, 0), labels: ['refactor'], additions: 310, deletions: 290, changed_files: 6,
    reviews: [{ id: 61, author: 'dave', state: 'approved', body: 'Clean.', submitted_at: ago(8 * H), commit_id: 'c0ffee1' }],
  });
  const p3 = mk('vendor', 'sdk', 3, 'Support custom CA bundles', 'alice', {
    review_requested: true, attention_since: ago(9 * D), last_activity: ago(9 * D), my_role: 'reviewer',
  }, { requested_reviewers: ['mhauck'], labels: ['security'], mergeable: null, mergeable_state: null });

  // Team review requests (not me personally): two from teammates, two from others.
  const team = (n: number, title: string, who: string, teams: string[], ageH: number) =>
    mk('acme', 'webapp', n, title, who, { last_activity: ago(ageH * H), attention_since: ago(ageH * H), my_role: 'watching' }, { requested_teams: teams, labels: ['team'], additions: 90, deletions: 14, changed_files: 5 });
  const p601 = team(601, 'Add pagination to the audit log', 'tina', ['platform'], 4);
  const p602 = team(602, 'Warm caches on boot', 'tina', ['platform', 'sre'], 9);
  const p603 = team(603, 'Upgrade protobuf to 4.x', 'zoe', ['platform'], 7);
  const p604 = team(604, 'Fix flaky e2e on CI', 'yuri', ['sre'], 26);

  // Watched author, draft, CI failing, a few comments.
  const p510 = mk('acme', 'webapp', 510, 'Experiment: edge cache for static assets', 'dana', {
    last_activity: ago(3 * H), draft: true, ci_state: 'failure',
  }, {
    draft: true, mergeable_state: 'draft', labels: ['experiment'], checks: checks(2, 1, 0, ['ci / e2e']),
    comments: [{ id: 21, author: 'dana', body: 'WIP, feedback on the approach welcome.', created_at: ago(3 * H) }, ...chatter(3, 2 * H, 300)],
  });
  p510.events = [ev(1, 'pushed_to_pr', 3 * H)];

  // Priority author, conflicts.
  const p520 = mk('acme', 'webapp', 520, 'Switch uploader to streaming bodies', 'alice', {
    last_activity: ago(40 * 60), ci_state: 'success', review_state: 'approved',
  }, {
    labels: ['feature'], mergeable: false, mergeable_state: 'dirty', additions: 520, deletions: 140, changed_files: 9,
    reviews: [{ id: 71, author: 'bob', state: 'approved', body: '', submitted_at: ago(2 * H), commit_id: 'a1b2c3d' }], comments: chatter(2, 40 * 60, 400),
  });
  p520.events = [ev(1, 'pushed_to_pr', 40 * 60)];

  // Muted author.
  const p12 = mk('other', 'lib', 12, 'Typo fixes in README', 'erin', { last_activity: ago(6 * H) }, { labels: ['docs'], additions: 3, deletions: 3, changed_files: 1 });

  // Snoozed review request.
  const p90 = mk('acme', 'infra', 90, 'Rotate deploy keys', 'frank', {
    review_requested: true, attention_since: ago(3 * D), last_activity: ago(3 * D), my_role: 'reviewer',
    snoozed_until: new Date(Date.now() + 20 * H * 1000).toISOString(),
  }, { requested_reviewers: ['mhauck'], labels: ['security', 'ops'] });

  // Done: merged and closed (leave the inbox; visible with state filters).
  const p455 = mk('acme', 'webapp', 455, 'Remove legacy feature flags', 'mhauck', {
    my_role: 'author', state: 'merged', last_activity: ago(4 * D), review_state: 'approved',
  }, { state: 'merged' });
  const p301 = mk('acme', 'webapp', 301, 'Try a different bundler', 'bob', { state: 'closed', last_activity: ago(12 * D) }, { state: 'closed' });
  // A second forge (GitHub Enterprise) so `host:` is demonstrable: one mine/draft, one review request, one watched draft.
  const g = (over: Partial<Base> = {}): Partial<Base> => ({ forge: 'ghe', ...over });
  const ghe = (n: number) => `https://ghe.corp.example/platform/billing/pull/${n}`;
  const g214 = mk('platform', 'billing', 214, 'Invoice rounding: use banker\'s rounding', 'mhauck', g({
    my_role: 'author', html_url: ghe(214), review_state: 'none', ci_state: 'failure', attention_since: ago(70 * 60), last_activity: ago(70 * 60),
  }), { labels: ['billing'], additions: 64, deletions: 20, changed_files: 4, checks: checks(4, 1, 0, ['ci / unit']) });
  const g220 = mk('platform', 'billing', 220, 'Add tax-exempt flag to customer model', 'gina', g({
    html_url: ghe(220), review_requested: true, my_role: 'reviewer', attention_since: ago(6 * H), last_activity: ago(5 * H), ci_state: 'failure',
  }), { requested_reviewers: ['mhauck'], labels: ['model'], additions: 210, deletions: 33, changed_files: 11, checks: checks(4, 1, 0, ['ci / migrations']) });
  const g223 = mk('platform', 'billing', 223, 'WIP: proration engine', 'mhauck', g({
    my_role: 'author', html_url: ghe(223), draft: true, ci_state: 'pending', last_activity: ago(9 * H), attention_since: ago(9 * H), last_seen: ago(8 * H),
  }), { draft: true, mergeable_state: 'draft', labels: ['wip'], additions: 340, deletions: 12, changed_files: 8, checks: checks(3, 0, 2) });
  const g225 = mk('platform', 'billing', 225, 'Spike: ledger event sourcing', 'dana', g({
    html_url: ghe(225), draft: true, last_activity: ago(4 * H), ci_state: 'none',
  }), { draft: true, mergeable_state: 'draft', labels: ['spike'], additions: 780, deletions: 0, changed_files: 15, checks: checks(0, 0, 0) });
  return [p482, p77, p512, p430, p501, p88, p497, p3, p601, p602, p603, p604, p510, p520, p12, p90, p455, p301, g214, g220, g223, g225];
}

export function createMockPrs(deps: MockPrDeps): Partial<Api> & { inboxItems(): InboxItem[] } {
  const prs = seed();
  const people = new Map<string, PersonTag[]>([['alice', ['watch', 'priority']], ['dana', ['watch']], ['erin', ['mute']]]);
  const gheForge: ForgeStatus = {
    id: 'ghe', kind: 'github', host: 'ghe.corp.example', enabled: true, me: 'mhauck', interval_secs: 0, polling: false,
    last_poll_at: ago(75), last_poll_ok: true, last_error: null, last_poll_ms: 1210, next_poll_at: null,
    rate_limit: { limit: 15000, remaining: 14820, reset: new Date(Date.now() + 30 * 60_000).toISOString() }, pr_count: 4, poll_errors: [],
  };
  const forge: ForgeStatus = {
    id: 'github', kind: 'github', host: 'github.com', enabled: true, me: 'mhauck', interval_secs: 0, polling: false,
    last_poll_at: ago(42), last_poll_ok: true, last_error: null, last_poll_ms: 812, next_poll_at: null,
    rate_limit: { limit: 5000, remaining: 4890, reset: new Date(Date.now() + 40 * 60_000).toISOString() }, pr_count: 12,
    poll_errors: [{ pr: 'vendor/sdk#3', message: '403 Resource protected by organization SAML enforcement' }],
    // Locked until its key is "unlocked" with the passphrase `hunter2`.
    octobot: {
      state: 'locked', endpoint: 'https://octobot.example.com', key_file: '~/.config/orochi/octobot_ed25519', since: ago(30),
      last_error: null, last_cause: null, retry_at: null, last_change_at: null, changes_received: 0,
    },
  };

  // One encrypted key for octobot and the ssh agent; the passphrase is `hunter2`.
  const keys: KeyStatus[] = [{
    key_file: '~/.config/orochi/octobot_ed25519', state: 'locked', used_by: ['octobot:github', 'ssh_agent'], since: ago(30),
    fingerprint: 'SHA256:mock0Fingerprint0mock0Fingerprint0mock0Fin', public_key: 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMockMockMockMockMockMockMockMockMockMock orochi',
  }];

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
    if (v.requested_teams?.length) return 'team_review_requests';
    if (tags.includes('watch') && !tags.includes('mute') && unseen) return 'watching';
    return null;
  }
  function view(p: MockPr): PrView {
    const tags = tagsOf(p.v.author);
    return {
      ...p.v,
      signals: computeSignals(p.v, p.detail, forge.me ?? 'mhauck'),
      repo_id: repoOf(p.v)?.id ?? null,
      author_tags: [...tags],
      group: groupOf(p.v, tags),
      unseen: !p.v.last_seen || p.v.last_seen < p.v.last_activity,
      snoozed: isSnoozed(p.v),
      my_requested_teams: [...(p.v.requested_teams ?? [])],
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
    if (v.group === 'team_review_requests') return 'team_review_requested';
    if (v.group === 'watching') return 'new_activity';
    if (v.review_state === 'changes_requested') return 'changes_requested';
    if (v.ci_state === 'failure') return 'ci_failed';
    if (v.review_state === 'approved') return 'approved';
    return 'activity';
  }

  /** Like the daemon (`PullRequest::author_attention`): why my own open PR (draft or not) needs me. */
  function authorAttention(v: PrView): InboxReason | null {
    if (v.my_role !== 'author' || v.state !== 'open') return null;
    if (v.signals?.mergeable === false || v.signals?.mergeable_state === 'dirty') return 'conflicts';
    if (v.ci_state === 'failure') return 'ci_failed';
    if (v.review_state === 'changes_requested') return 'changes_requested';
    if (v.review_state === 'approved') return 'approved';
    return null;
  }

  function inboxItems(): InboxItem[] {
    const out: InboxItem[] = [];
    for (const p of prs) {
      const v = view(p);
      const mine = authorAttention(v);
      // Like the daemon: my PRs that need me, and review requests (personal or via my teams); drafts flagged.
      if (v.snoozed) continue;
      if (!mine && v.group !== 'review_requests' && v.group !== 'team_review_requests') continue;
      const group = mine ? 'my_prs' : v.group!;
      const since = v.attention_since ?? v.last_activity;
      out.push({
        id: `pr-${v.owner}-${v.repo}-${v.number}`,
        kind: mine ? 'pr_activity' : 'review_request',
        // A review-requested PR with a linked task is one row that opens that task (docs/api.md inbox).
        task_id: group === 'review_requests' || group === 'my_prs' ? (v.task_ids[0] ?? null) : null, permission_id: null, title: v.title, since, snoozed_until: null, group,
        pr: { forge: v.forge, owner: v.owner, repo: v.repo, number: v.number },
        author: v.author, author_tags: v.author_tags, reason: mine ?? reasonOf(v), ...(v.draft ? { draft: true } : {}),
        ...(group === 'team_review_requests' ? { teams: [...(v.requested_teams ?? [])].sort(), ...(MOCK_TEAMMATES.includes(v.author.toLowerCase()) ? { from_teammate: true } : {}) } : {}),
      });
    }
    return out.sort((a, b) => {
      const ga = GROUP_ORDER.indexOf(a.group!);
      const gb = GROUP_ORDER.indexOf(b.group!);
      if (ga !== gb) return ga - gb;
      if (!!a.from_teammate !== !!b.from_teammate) return a.from_teammate ? -1 : 1;
      return compareInbox(a.group!, a, b);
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
    async prUnseen(r) {
      const p = find(r);
      p.v.last_seen = null;
      emitPr(p);
      return view(p);
    },
    async prRemoveReviewRequest(r, body) {
      const p = find(r);
      if ('team' in body) {
        const slug = (p.v.requested_teams ?? []).find((t) => t.toLowerCase() === body.team.toLowerCase());
        if (!slug) throw new ApiError(409, 'conflict', `team "${body.team}" is not one of your teams with a requested review`);
        p.v.requested_teams = (p.v.requested_teams ?? []).filter((t) => t !== slug);
        p.detail.requested_teams = p.v.requested_teams;
        p.events.push({ id: Date.now(), at: now(), kind: 'review_request_removed', event: { type: 'review_request_removed', team: slug } });
      } else {
        if (!p.v.review_requested) throw new ApiError(409, 'conflict', 'a review is not requested of you personally');
        p.v.review_requested = false;
        p.detail.requested_reviewers = [];
        p.events.push({ id: Date.now(), at: now(), kind: 'review_request_removed', event: { type: 'review_request_removed', user: forge.me ?? 'mhauck' } });
      }
      emitPr(p);
      return view(p);
    },
    async prRefresh(r) {
      const p = find(r);
      await new Promise((res) => setTimeout(res, 300));
      forge.last_poll_at = now();
      emitPr(p);
      return { ...view(p), detail: structuredClone(p.detail), events: structuredClone(p.events) } as PrDetailView;
    },
    async prDiff(r) {
      const p = find(r);
      await new Promise((res) => setTimeout(res, 150));
      const { files, truncated } = mockPrFiles(p.v.number);
      return {
        forge: p.v.forge, owner: p.v.owner, repo: p.v.repo, number: p.v.number,
        head_sha: p.v.head_sha, base_ref: p.v.base_ref, head_ref: p.v.head_ref,
        stats: {
          files: p.detail.changed_files && p.detail.changed_files > files.length ? p.detail.changed_files : files.length,
          additions: files.reduce((n, f) => n + f.additions, 0),
          deletions: files.reduce((n, f) => n + f.deletions, 0),
        },
        truncated, files: structuredClone(files),
      } as PrDiffResponse;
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
    async prWatch(r) {
      const p = find(r);
      p.v.watch_until = new Date(Date.now() + 30 * 86400 * 1000).toISOString();
      p.v.watch_reason = 'manual';
      emitPr(p);
      return view(p);
    },
    async prUnwatch(r) {
      const p = find(r);
      p.v.watch_until = null;
      p.v.watch_reason = null;
      emitPr(p);
      return view(p);
    },
    async prWatchLink(url) {
      const l = parsePrLink(url);
      if (!l) throw new ApiError(400, 'bad_request', `not a PR link: ${JSON.stringify(url)}`);
      const p = prs.find((x) => x.v.owner === l.owner && x.v.repo === l.repo && x.v.number === l.number);
      if (!p) throw new ApiError(400, 'bad_request', `could not fetch ${l.owner}/${l.repo}#${l.number} (mock)`);
      p.v.watch_until = new Date(Date.now() + 30 * 86400 * 1000).toISOString();
      p.v.watch_reason = 'manual';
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
      if (req.blank && req.prompt) throw new ApiError(400, 'bad_request', '`blank` starts without a first message; drop `prompt` or `blank`');
      const url = p.v.html_url;
      const prompt = req.blank ? '' : req.prompt || (req.kind === 'review' ? `Review this PR: ${url}` : `Triage review feedback on this PR: ${url}`);
      const t = deps.startTask(req.kind, title, repo.id, p.v.number, prompt);
      emitPr(p);
      return t;
    },
    async teams() {
      return [
        { forge: 'github', org: 'acme', slug: 'platform-core', members: ['alice', 'bob', 'carol', 'frank', 'gina'] },
        { forge: 'github', org: 'acme', slug: 'webapp', members: ['carol', 'dave', 'hugo'] },
        { forge: 'ghe', org: 'corp', slug: 'infra', members: [] },
      ];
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
      return [structuredClone(forge), structuredClone(gheForge)];
    },
    async forgeEvents(o = {}) {
      const mk = (id: number, secs: number, p: [string, string, number, string | null], kind: string, extra: Record<string, unknown> = {}): ForgeEventItem => ({
        id, forge: 'github', owner: p[0], repo: p[1], number: p[2], title: p[3], kind, at: ago(secs), event: { type: kind, ...extra },
      });
      const a: [string, string, number, string | null] = ['acme', 'webapp', 482, 'Docs: API examples for tasks endpoint'];
      const b: [string, string, number, string | null] = ['acme', 'webapp', 471, 'Retry cap for the sync client'];
      const c: [string, string, number, string | null] = ['vendor', 'sdk', 3, null];
      const all = [
        mk(9, 120, a, 'comment_added', { author: 'bob', comment_id: 1, inline: true }),
        mk(8, 50 * 60, a, 'review_submitted', { author: 'bob', state: 'changes_requested', review_id: 1 }),
        mk(7, 2 * H, b, 'checks_completed', { conclusion: 'failure', head_sha: 'abc1234' }),
        mk(6, 3 * H, b, 'pushed_to_pr', { head_sha: 'abc1234' }),
        mk(5, 5 * H, a, 'review_requested'),
        mk(4, 8 * H, a, 'checks_completed', { conclusion: 'success', head_sha: 'def5678' }),
        mk(3, D, c, 'pr_merged'),
        mk(2, 2 * D, c, 'pr_closed'),
      ];
      return all.filter((e) => !o.forge || e.forge === o.forge).slice(0, o.limit ?? 100);
    },
    async keys() {
      return structuredClone(keys);
    },
    async unlockKey(keyFile, passphrase) {
      const k = keys.find((x) => x.key_file === keyFile);
      if (!k) throw new ApiError(404, 'not_found', `no key ${keyFile} is configured`);
      if (k.state !== 'locked') throw new ApiError(409, 'conflict', `key ${keyFile} is not waiting for a passphrase`);
      if (!passphrase) throw new ApiError(400, 'bad_request', 'passphrase is empty');
      await new Promise((res) => setTimeout(res, 400));
      if (passphrase !== 'hunter2') throw new ApiError(400, 'bad_request', 'wrong passphrase');
      Object.assign(k, { state: 'unlocked', since: now() });
      deps.emit({ type: 'key_status', key: structuredClone(k) });
      if (forge.octobot?.key_file === keyFile) {
        forge.octobot = { ...forge.octobot, state: 'connected', since: now() };
        deps.emit({ type: 'forge_status', status: structuredClone(forge) });
      }
      return structuredClone(k);
    },
    async forgePoll(id) {
      if (id && id !== forge.id && id !== gheForge.id) throw new ApiError(404, 'not_found', `forge ${id} not found`);
      const targets = [forge, gheForge].filter((f) => !id || f.id === id);
      for (const f of targets) {
        f.polling = true;
        deps.emit({ type: 'forge_status', status: structuredClone(f) });
      }
      await new Promise((res) => setTimeout(res, 1200));
      for (const f of targets) {
        f.polling = false;
        f.last_poll_at = now();
        f.last_poll_ok = true;
        f.last_poll_ms = 400 + Math.floor(Math.random() * 600);
        if (f.rate_limit) f.rate_limit.remaining -= 7;
        deps.emit({ type: 'forge_status', status: structuredClone(f) });
      }
      return [structuredClone(forge), structuredClone(gheForge)];
    },
  };
  return Object.assign(api, { inboxItems });
}
