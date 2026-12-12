// Mock-mode backend for per-task permission mode / model / effort (mirrors orochi_core::settings).

import { ApiError } from './api';
import { AUTO_NOTE, type EffectiveSettings, type HarnessCapabilities, type Options, type Resolved } from './taskSettings';

const CONFIG = { permission_mode: 'manual', model: 'sonnet', effort: null as string | null };
const KIND_MODE: Record<string, string> = { review: 'plan', triage: 'plan' };

const MODES = [
  ['manual', 'Manual', 'Claude asks before edits and commands; the requests land in your inbox for approval.', 'normal'],
  ['acceptEdits', 'Accept edits', 'File edits are allowed without asking; other risky actions still ask you.', 'normal'],
  ['plan', 'Plan', 'Read-only planning: Claude researches and proposes a plan but does not edit.', 'normal'],
  ['auto', 'Auto', AUTO_NOTE(), 'auto'],
  ['dontAsk', "Don't ask", 'Never asks: anything not already allowed is denied.', 'normal'],
  ['bypassPermissions', 'Bypass permissions', 'DANGEROUS: all permission checks are off, including orochi\'s approval flow. Needs allow_bypass_permissions in the config.', 'dangerous'],
] as const;
const EFFORTS = ['low', 'medium', 'high', 'xhigh', 'max'];

function effectiveFor(kind: string, own: { permission_mode?: string | null; model?: string | null; effort?: string | null }): EffectiveSettings {
  const mode: Resolved = own.permission_mode
    ? { value: own.permission_mode, source: 'task' }
    : KIND_MODE[kind]
      ? { value: KIND_MODE[kind], source: 'kind' }
      : { value: CONFIG.permission_mode, source: 'global' };
  const model: Resolved = own.model ? { value: own.model, source: 'task' } : { value: CONFIG.model, source: 'global' };
  const effort: Resolved = own.effort
    ? { value: own.effort, source: 'task' }
    : CONFIG.effort
      ? { value: CONFIG.effort, source: 'global' }
      : { value: null, source: 'default' };
  return { permission_mode: mode, model, effort };
}

export const mockEffective = (t: { kind: string; permission_mode?: string | null; model?: string | null; effort?: string | null }) => effectiveFor(t.kind, t);

export const CLAUDE_CAPS: HarnessCapabilities = {
  rewind: true, fork: true, slash_commands: true, sub_work: true, stop_task: true, background: true, plan_mode: true,
  efforts: EFFORTS, rate_limits: true, inline_images: true, permission_modes: MODES.map((m) => m[0]),
};
/** What the Codex backend lacks: plan mode, `max` effort, rewind, fork, sub-work, background, slash commands. */
export const CODEX_CAPS: HarnessCapabilities = {
  rewind: false, fork: false, slash_commands: false, sub_work: false, stop_task: false, background: false, plan_mode: false,
  efforts: ['low', 'medium', 'high', 'xhigh'], rate_limits: false, inline_images: false, permission_modes: ['manual', 'acceptEdits', 'auto'],
};

export const MOCK_OPTIONS: Options = {
  models: [
    { id: 'fable', label: 'Fable', vendor: 'anthropic' },
    { id: 'opus', label: 'Opus', vendor: 'anthropic' },
    { id: 'sonnet', label: 'Sonnet', vendor: 'anthropic' },
    { id: 'haiku', label: 'Haiku', vendor: 'anthropic' },
    { id: 'gpt-5-codex', label: 'GPT-5 Codex', vendor: 'open_ai' },
    { id: 'gpt-5', label: 'GPT-5', vendor: 'open_ai' },
  ],
  harness_capabilities: { claude: CLAUDE_CAPS, codex: CODEX_CAPS },
  permission_modes: MODES.map(([id, label, description, risk]) => ({ id, label, description, risk, enabled: id !== 'bypassPermissions' })),
  efforts: EFFORTS,
  suggested_models: ['fable', 'opus', 'sonnet', 'haiku'],
  allow_bypass_permissions: false,
  defaults: Object.fromEntries(['work', 'review', 'triage', 'scratch'].map((k) => [k, effectiveFor(k, {})])),
};

/** Validate like the daemon (400 on bad values); keys that are absent stay absent, `null` clears. */
export function validateMockSettings(b: { permission_mode?: string | null; model?: string | null; effort?: string | null }) {
  const out: { permission_mode?: string | null; model?: string | null; effort?: string | null } = {};
  if (b.permission_mode !== undefined) {
    if (b.permission_mode === null) out.permission_mode = null;
    else {
      const m = b.permission_mode.trim() === 'default' ? 'manual' : b.permission_mode.trim();
      if (!MODES.some((x) => x[0] === m)) throw new ApiError(400, 'bad_request', `unknown permission mode "${b.permission_mode}"`);
      if (m === 'bypassPermissions') throw new ApiError(400, 'bad_request', 'bypassPermissions is refused unless `allow_bypass_permissions = true` is set in the config');
      out.permission_mode = m;
    }
  }
  if (b.model !== undefined) {
    if (b.model === null) out.model = null;
    else {
      const m = b.model.trim();
      if (!m || /\s/.test(m)) throw new ApiError(400, 'bad_request', `invalid model "${b.model}"`);
      out.model = m;
    }
  }
  if (b.effort !== undefined) {
    if (b.effort === null) out.effort = null;
    else if (!EFFORTS.includes(b.effort.trim())) throw new ApiError(400, 'bad_request', `unknown effort "${b.effort}"`);
    else out.effort = b.effort.trim();
  }
  return out;
}
