// Mock M4 backend: drafts, rules and firings (docs/api-m4.md).

import type { Api } from './api';
import { ApiError } from './api';
import type {
  Draft, DraftPatch, InboxItem, OrchEvent, RuleFiring, RuleView, TaskView,
} from './types';

const ago = (s: number) => new Date(Date.now() - s * 1000).toISOString();
const now = () => new Date().toISOString();
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
let n = 0;

export interface MockDraftDeps {
  emit(e: OrchEvent): void;
  tasks: Record<string, TaskView>;
}

const KIND_LABEL: Record<Draft['kind'], string> = {
  review: 'Draft review', reply: 'Draft reply', push: 'Push', open_pr: 'Open PR', reset_slot: 'Reset slot',
};

function seedDrafts(): Draft[] {
  const pr = { forge: 'github', owner: 'acme', repo: 'webapp', number: 501 };
  const base = (over: Partial<Draft>) => ({
    status: 'pending', rev: 1, task_id: null, pr: null, source: 'rule', rule: null, decided_at: null,
    error: null, result: null, updated_at: ago(600), ...over,
  });
  return [
    {
      ...base({ pr, task_id: 'T3', rule: 'pre-review watched authors', created_at: ago(1800), updated_at: ago(1800) }),
      id: 'D1', kind: 'review', title: 'Review of acme/webapp#501',
      payload: {
        event: 'request_changes', commit_id: 'a1b2c3d',
        body: 'Thanks for the retry work. Two things block this:\n\n1. `retryWithBackoff` retries on 4xx other than 429, which will hammer the API on auth failures.\n2. The jitter calculation uses `Math.random()` directly, which makes the tests flaky.',
        comments: [
          { path: 'src/http/client.ts', line: 42, side: 'right', body: 'Only retry 429 and 5xx; a 401 will never succeed on retry.' },
          { path: 'src/http/client.ts', line: 57, side: 'right', body: 'Inject the random source so tests can pin it.' },
          { path: 'src/http/client.test.ts', line: 12, side: 'right', body: 'nit: name this after the behaviour, not the function.' },
        ],
      },
    } as Draft,
    {
      ...base({ pr: { forge: 'github', owner: 'mhauck', repo: 'orch', number: 77 }, task_id: 'T3', source: 'agent', created_at: ago(900), updated_at: ago(900) }),
      id: 'D2', kind: 'reply', title: 'Reply on mhauck/orch#77',
      payload: { body: 'Good catch, switched to `wait_idle` and removed the sleep. Pushing shortly.', in_reply_to: 9021 },
    } as Draft,
    {
      ...base({ pr: null, task_id: 'T3', source: 'agent', created_at: ago(500), updated_at: ago(500) }),
      id: 'D3', kind: 'push', title: 'Push mhauck/config-loader (2 commits)',
      payload: {
        branch: 'mhauck/config-loader', remote: 'origin', base: 'origin/main', head_sha: 'e4f5a6b7c8d9', ahead: 2,
        commits: [
          { sha: 'e4f5a6b7c8d9', subject: 'Tests and README for the loader' },
          { sha: '9a8b7c6d5e4f', subject: 'Extract config loader module, return Result' },
        ],
        files: [
          { path: 'src/config/loader.rs', additions: 64, deletions: 0 },
          { path: 'src/config.rs', additions: 3, deletions: 41 },
          { path: 'src/main.rs', additions: 6, deletions: 4 },
          { path: 'README.md', additions: 9, deletions: 0 },
        ],
        additions: 82, deletions: 45,
      },
    } as Draft,
    {
      ...base({ pr: null, task_id: 'T3', source: 'user', created_at: ago(300), updated_at: ago(300) }),
      id: 'D4', kind: 'open_pr', title: 'Open PR: Refactor config loader',
      payload: {
        owner: 'mhauck', repo: 'orch', title: 'Refactor config loader',
        body: 'Splits config loading into its own module and stops swallowing parse errors.\n\n- `load` now returns `Result`\n- adds tests for missing file and malformed TOML',
        head: 'mhauck/config-loader', base: 'main', draft: true,
      },
    } as Draft,
    {
      ...base({ status: 'approved', pr, task_id: null, source: 'agent', created_at: ago(86400), updated_at: ago(86000), decided_at: ago(86000) }),
      id: 'D0', kind: 'reply', title: 'Reply on acme/webapp#501',
      payload: { body: 'Rebased on main.', in_reply_to: null },
      result: { posted: 'reply', pr: 'acme/webapp#501' },
    } as Draft,
  ];
}

function seedRules(): RuleView[] {
  const r = (name: string, over: Partial<RuleView>): RuleView => ({
    name, enabled: false, file_enabled: false, overridden: false, on: 'ReviewRequested', when: {}, do: {},
    max_per_hour: 5, error: null, warnings: [], fired_last_hour: 0, last_fired_at: null, ...over,
  });
  return [
    r('pre-review watched authors', {
      enabled: true, file_enabled: true, fired_last_hour: 1, last_fired_at: ago(1800),
      when: { author_tag: 'watch', repo: '*' },
      do: { start_task: { kind: 'review', prompt: 'prompts/pre-review.md', draft_only: true } },
    }),
    r('address requested changes', {
      on: 'ReviewSubmitted', when: { role: 'author', state: 'changes_requested' },
      do: { wake_task: { prompt: 'prompts/address-feedback.md' } },
    }),
    r('triage my CI failures', {
      on: 'ChecksCompleted', when: { role: 'author', conclusion: 'failure' }, max_per_hour: 3,
      do: { wake_task: { prompt: 'prompts/ci-triage.md' } },
      warnings: ['wake_task prompt: unknown template variable {{checks.names}}'],
    }),
    r('broken example', { on: '', error: 'unknown event "ReviewRequestd" (expected one of: ReviewRequested, ReviewSubmitted, CommentAdded, ChecksCompleted, PushedToPr, PrMerged, PrClosed)' }),
  ];
}

function seedFirings(): RuleFiring[] {
  const pr = { forge: 'github', owner: 'acme', repo: 'webapp', number: 501 };
  const f = (id: number, over: Partial<RuleFiring>): RuleFiring => ({
    id, rule: 'pre-review watched authors', event: 'ReviewRequested', pr, head_sha: 'a1b2c3d', outcome: 'fired',
    action: 'start_task', task_id: null, detail: 'started review task', at: ago(1800), ...over,
  });
  return [
    f(3, { outcome: 'skipped_dedupe', detail: 'already fired for this PR, event and head sha', at: ago(600) }),
    f(2, { outcome: 'skipped_rate_limit', pr: { ...pr, number: 497 }, detail: 'rate limit: 5 firings in the last hour (max 5)', at: ago(4000) }),
    f(1, { task_id: 'T3' }),
  ];
}

export function createMockDrafts(deps: MockDraftDeps) {
  const drafts: Draft[] = seedDrafts();
  const rules: RuleView[] = seedRules();
  const firings: RuleFiring[] = seedFirings();
  const find = (id: string) => {
    const d = drafts.find((x) => x.id === id);
    if (!d) throw new ApiError(404, 'not_found', `draft ${id} not found`);
    return d;
  };
  const changed = (d: Draft) => {
    d.updated_at = now();
    deps.emit({ type: 'draft_updated', draft: structuredClone(d) });
    deps.emit({ type: 'inbox_changed' });
  };
  const pending = (d: Draft) => {
    if (d.status !== 'pending') throw new ApiError(409, 'conflict', `draft ${d.id} is ${d.status}`);
  };

  function inboxItems(): InboxItem[] {
    return drafts
      .filter((d) => d.status === 'pending')
      .map((d) => ({
        id: `draft:${d.id}`, kind: 'draft' as const, task_id: d.task_id, permission_id: null,
        title: `${KIND_LABEL[d.kind]}: ${d.title}`, since: d.created_at, snoozed_until: null,
        group: 'drafts_to_approve' as const, pr: d.pr, author: null, author_tags: [], reason: null, draft_id: d.id,
      }));
  }

  function newDraft(d: Omit<Draft, 'id' | 'status' | 'rev' | 'created_at' | 'updated_at' | 'decided_at' | 'error' | 'result'>): Draft {
    const full = {
      ...d, id: `D${100 + ++n}`, status: 'pending', rev: 1, created_at: now(), updated_at: now(),
      decided_at: null, error: null, result: null,
    } as Draft;
    drafts.push(full);
    deps.emit({ type: 'draft_created', draft: structuredClone(full) });
    deps.emit({ type: 'inbox_changed' });
    return full;
  }

  const api: Partial<Api> = {
    async listDrafts(q = {}) {
      const st = q.status ?? 'pending';
      return drafts
        .filter((d) => (st === 'all' || d.status === st) && (!q.kind || d.kind === q.kind) && (!q.task_id || d.task_id === q.task_id))
        .map((d) => structuredClone(d))
        .sort((a, b) => (a.created_at < b.created_at ? 1 : -1));
    },
    async getDraft(id) {
      return structuredClone(find(id));
    },
    async patchDraft(id, p: DraftPatch) {
      const d = find(id);
      pending(d);
      if (p.rev !== undefined && p.rev !== d.rev) throw new ApiError(409, 'conflict', `draft ${id} was edited (revision ${d.rev}); reload it`);
      if (d.kind === 'push' || d.kind === 'reset_slot') throw new ApiError(400, 'bad_request', 'push drafts cannot be edited; discard it or re-propose');
      if (d.kind === 'review') {
        if (p.body !== undefined) d.payload.body = p.body;
        if (p.event) d.payload.event = p.event;
        if (p.comments) d.payload.comments = p.comments;
        if (!d.payload.body.trim() && !d.payload.comments.length) throw new ApiError(400, 'bad_request', 'a review needs a body or inline comments');
      } else if (d.kind === 'reply') {
        if (p.body !== undefined) {
          if (!p.body.trim()) throw new ApiError(400, 'bad_request', 'reply body must not be empty');
          d.payload.body = p.body;
        }
      } else {
        if (p.title !== undefined) { d.payload.title = p.title; d.title = `Open PR: ${p.title}`; }
        if (p.body !== undefined) d.payload.body = p.body;
        if (p.base !== undefined) d.payload.base = p.base;
        if (p.draft !== undefined) d.payload.draft = p.draft;
      }
      d.rev += 1;
      d.error = null;
      changed(d);
      return structuredClone(d);
    },
    async approveDraft(id, rev) {
      const d = find(id);
      pending(d);
      if (rev !== undefined && rev !== d.rev) throw new ApiError(409, 'conflict', `draft ${id} was edited (revision ${d.rev}); reload it`);
      await sleep(350);
      d.status = 'approved';
      d.decided_at = now();
      d.result =
        d.kind === 'review' ? { posted: 'review', pr: d.pr ? `${d.pr.owner}/${d.pr.repo}#${d.pr.number}` : null, comments: d.payload.comments.length }
        : d.kind === 'reply' ? { posted: 'reply' }
        : d.kind === 'reset_slot' ? { reset: { slot: d.payload.slot_name, task_id: d.task_id } }
        : d.kind === 'push' ? { pushed: { remote: d.payload.remote, branch: d.payload.branch, sha: d.payload.head_sha } }
        : { pr: { owner: d.payload.owner, repo: d.payload.repo, number: 512 }, url: `https://github.com/${d.payload.owner}/${d.payload.repo}/pull/512` };
      changed(d);
      return structuredClone(d);
    },
    async discardDraft(id) {
      const d = find(id);
      pending(d);
      d.status = 'discarded';
      d.decided_at = now();
      changed(d);
      return structuredClone(d);
    },
    async taskPushDraft(taskId) {
      const t = deps.tasks[taskId];
      if (!t) throw new ApiError(404, 'not_found', `task ${taskId} not found`);
      const ex = drafts.find((d) => d.kind === 'push' && d.task_id === taskId && d.status === 'pending');
      if (ex) { ex.rev += 1; changed(ex); return structuredClone(ex); }
      if (!t.branch) throw new ApiError(409, 'conflict', 'task has no branch yet');
      return structuredClone(newDraft({
        kind: 'push', task_id: taskId, pr: null, title: `Push ${t.branch} (1 commit)`, source: 'user', rule: null,
        payload: {
          branch: t.branch, remote: 'origin', base: 'origin/main', head_sha: 'f00dfeed1234', ahead: 1,
          commits: [{ sha: 'f00dfeed1234', subject: 'Work in progress' }],
          files: [{ path: 'src/lib.rs', additions: 12, deletions: 2 }], additions: 12, deletions: 2,
        },
      } as never));
    },
    async taskOpenPrDraft(taskId, r = {}) {
      const t = deps.tasks[taskId];
      if (!t) throw new ApiError(404, 'not_found', `task ${taskId} not found`);
      if (!t.branch) throw new ApiError(409, 'conflict', 'task has no branch yet');
      const title = r.title || t.title;
      return structuredClone(newDraft({
        kind: 'open_pr', task_id: taskId, pr: null, title: `Open PR: ${title}`, source: 'user', rule: null,
        payload: { owner: 'acme', repo: t.repo_name ?? 'repo', title, body: r.body ?? '', head: t.branch, base: r.base ?? 'main', draft: r.draft ?? true },
      } as never));
    },
    async listRules() {
      return structuredClone(rules);
    },
    async rulesStatus() {
      return { path: '~/.config/orch/rules.toml', loaded_at: ago(120), rule_count: rules.length, error: null };
    },
    async reloadRules() {
      await sleep(150);
      return { path: '~/.config/orch/rules.toml', loaded_at: now(), rule_count: rules.length, error: null, rules: structuredClone(rules) };
    },
    async setRuleEnabled(name, enabled) {
      const r = rules.find((x) => x.name === name);
      if (!r) throw new ApiError(404, 'not_found', `rule ${name} not found`);
      if (r.error) throw new ApiError(409, 'conflict', 'rule is invalid');
      r.enabled = enabled;
      r.overridden = enabled !== r.file_enabled;
      return structuredClone(r);
    },
    async ruleFirings(q = {}) {
      return structuredClone(firings.filter((f) => !q.rule || f.rule === q.rule)).slice(0, q.limit ?? 50);
    },
  };
  return Object.assign(api, { inboxItems });
}
