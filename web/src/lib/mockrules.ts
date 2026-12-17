// Mock M4 backend: rules and firings (docs/api-m4.md).

import type { Api } from './api';
import { ApiError } from './api';
import type {
  PrCommandKey, PrCommands, RuleFiring, RuleView,
} from './types';

const ago = (s: number) => new Date(Date.now() - s * 1000).toISOString();
const now = () => new Date().toISOString();
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

function seedRules(): RuleView[] {
  const r = (name: string, over: Partial<RuleView>): RuleView => ({
    name, enabled: false, file_enabled: false, overridden: false, on: 'ReviewRequested', when: {}, do: {},
    max_per_hour: 5, error: null, warnings: [], fired_last_hour: 0, last_fired_at: null, ...over,
  });
  return [
    r('pre-review watched authors', {
      enabled: true, file_enabled: true, fired_last_hour: 1, last_fired_at: ago(1800),
      when: { author_tag: 'watch', repo: '*' },
      do: { start_task: { kind: 'review', prompt: 'prompts/pre-review.md' } },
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
    r('broken example', { on: '', error: 'unknown event "ReviewRequestd" (expected one of: ReviewRequested, ReviewSubmitted, CommentAdded, ChecksCompleted, PushedToPr, PrMerged, PrClosed, MergeConflict)' }),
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

export function createMockRules() {
  const rules: RuleView[] = seedRules();
  const firings: RuleFiring[] = seedFirings();
  const defaults = { review: 'Review this PR', re_review: 'Re-review this PR', respond: 'Triage review feedback on this PR', ci_finished: 'CI finished on this PR', conflicts: 'This PR has merge conflicts with its base branch' };
  const prCommands: PrCommands = { ...defaults, review: '/review-pr', defaults, path: '~/.config/orochi/config.toml' };
  const api: Partial<Api> = {
    async listRules() {
      return structuredClone(rules);
    },
    async rulesStatus() {
      return { path: '~/.config/orochi/rules.toml', loaded_at: ago(120), rule_count: rules.length, error: null };
    },
    async reloadRules() {
      await sleep(150);
      return { path: '~/.config/orochi/rules.toml', loaded_at: now(), rule_count: rules.length, error: null, rules: structuredClone(rules) };
    },
    async setRuleEnabled(name, enabled) {
      const r = rules.find((x) => x.name === name);
      if (!r) throw new ApiError(404, 'not_found', `rule ${name} not found`);
      if (r.error) throw new ApiError(409, 'conflict', 'rule is invalid');
      r.enabled = enabled;
      r.overridden = enabled !== r.file_enabled;
      return structuredClone(r);
    },
    async prCommands() {
      return structuredClone(prCommands);
    },
    async setPrCommands(patch) {
      await sleep(150);
      for (const [k, v] of Object.entries(patch)) {
        if (v.includes('{{')) throw new ApiError(400, 'bad_request', `${k}: agent prompts are static text without {{...}} variables`);
        if (v.includes('\n')) throw new ApiError(400, 'bad_request', `${k}: one line only`);
        prCommands[k as PrCommandKey] = v.trim() || (k === 'review' ? prCommands.defaults.review : '');
      }
      return { ...structuredClone(prCommands), restart_required: [] };
    },
    async ruleFirings(q = {}) {
      return structuredClone(firings.filter((f) => !q.rule || f.rule === q.rule)).slice(0, q.limit ?? 50);
    },
  };
  return api;
}
