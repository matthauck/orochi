// Pure helpers for the per-task permission mode / model / effort selectors (docs/api.md, GET /api/options).

export type SettingField = 'permission_mode' | 'model' | 'effort';
export type SettingSource = 'task' | 'kind' | 'global' | 'default';
export type ModeRisk = 'normal' | 'auto' | 'dangerous';

export interface Resolved {
  value: string | null;
  source: SettingSource;
}
export interface EffectiveSettings {
  permission_mode: Resolved;
  model: Resolved;
  effort: Resolved;
}
export interface ModeOption {
  id: string;
  label: string;
  description: string;
  risk: ModeRisk;
  enabled: boolean;
}
export type Vendor = 'anthropic' | 'open_ai';
export interface ModelInfo {
  id: string;
  label: string;
  vendor: Vendor;
  /** Efforts this model accepts, when known (codex lists them per model); else the harness's list. */
  efforts?: string[];
  /** What the model is for, in one sentence. */
  description?: string;
  /** On a family alias (`luna`): the model it stands for now, the family's newest. */
  alias_of?: string;
  /** The backend's own default model for its vendor (codex reports one). */
  is_default?: boolean;
  /** The effort the backend uses for this model when none is set (codex reports one). */
  default_effort?: string;
}
export interface HarnessCapabilities {
  rewind: boolean;
  fork: boolean;
  slash_commands: boolean;
  sub_work: boolean;
  stop_task: boolean;
  background: boolean;
  plan_mode: boolean;
  efforts: string[];
  rate_limits: boolean;
  inline_images: boolean;
  permission_modes: string[];
}
export interface Options {
  permission_modes: ModeOption[];
  efforts: string[];
  suggested_models: string[];
  /** Model catalog with vendors; absent on older daemons (use `suggested_models`). */
  models?: ModelInfo[];
  /** Capabilities of each registered harness, by name. */
  harness_capabilities?: Record<string, HarnessCapabilities>;
  allow_bypass_permissions: boolean;
  defaults: Record<string, EffectiveSettings>;
}

/** Shown while GET /api/options has not answered (or on an older daemon). */
export const FALLBACK_OPTIONS: Options = {
  permission_modes: [
    { id: 'manual', label: 'Manual', description: 'Claude asks before edits and commands.', risk: 'normal', enabled: true },
    { id: 'acceptEdits', label: 'Accept edits', description: 'File edits are allowed without asking.', risk: 'normal', enabled: true },
    { id: 'plan', label: 'Plan', description: 'Read-only planning.', risk: 'normal', enabled: true },
    { id: 'auto', label: 'Auto', description: AUTO_NOTE(), risk: 'auto', enabled: true },
    { id: 'dontAsk', label: "Don't ask", description: 'Anything not already allowed is denied.', risk: 'normal', enabled: true },
    { id: 'bypassPermissions', label: 'Bypass permissions', description: 'DANGEROUS: all permission checks are off.', risk: 'dangerous', enabled: false },
  ],
  efforts: ['low', 'medium', 'high', 'xhigh', 'max'],
  suggested_models: ['fable', 'opus', 'sonnet', 'haiku'],
  allow_bypass_permissions: false,
  defaults: {},
};

/** Honest description of auto mode: Claude's classifier decides; blocked actions never reach the inbox. */
export function AUTO_NOTE(): string {
  return "Claude's own classifier approves or blocks each action. Blocked actions are denied, not sent to your inbox, so orochi approvals are mostly not raised.";
}

const FIELD_NAME: Record<SettingField, string> = { permission_mode: 'Mode', model: 'Model', effort: 'Effort' };
export const fieldName = (f: SettingField) => FIELD_NAME[f];

export const SOURCE_LABEL: Record<SettingSource, string> = {
  task: 'set on this task',
  kind: 'config, per task kind',
  global: 'config',
  default: 'not set in orochi; claude uses its own default (your ~/.claude settings or account default)',
};

/** Defaults for a task kind (falls back to `work`, then nothing). */
export function defaultsFor(opts: Options, kind: string): EffectiveSettings | null {
  return opts.defaults[kind] ?? opts.defaults['work'] ?? null;
}

/** The backend a setting applies to, so "no value" can name its own default: its vendor and the model it runs. */
export interface Backend {
  vendor: Vendor;
  model?: string | null;
}

/** What "no value" means on `b` ("Claude Code default" when unknown): Codex's own default, with the model's effort when it says. */
export function backendDefault(f: SettingField, opts: Options, b?: Backend | null): string {
  if (b?.vendor !== 'open_ai') return 'Claude Code default';
  const ml = (b.model ?? '').trim().toLowerCase();
  const effort = f === 'effort' && ml ? opts.models?.find((m) => m.id.toLowerCase() === ml)?.default_effort : undefined;
  return effort ? `${effort}, Codex default` : 'Codex default';
}

/** Display text of a raw value. */
export function valueLabel(f: SettingField, value: string | null, opts: Options, b?: Backend | null): string {
  if (value == null) return backendDefault(f, opts, b);
  if (f === 'permission_mode') return opts.permission_modes.find((m) => m.id === value)?.label ?? value;
  return value;
}

/** "Default (sonnet)" / "Default (Claude Code default)" for the option that clears the override. */
export function defaultLabel(f: SettingField, opts: Options, kind: string, b?: Backend | null): string {
  const d = defaultsFor(opts, kind)?.[f];
  return `Default (${valueLabel(f, d?.value ?? null, opts, b)})`;
}

export function modeRisk(id: string | null | undefined, opts: Options): ModeRisk {
  return opts.permission_modes.find((m) => m.id === id)?.risk ?? 'normal';
}

/** What a task will run with: its own `effective` block, else defaults + overrides computed client-side. */
export function effectiveOf(
  t: { kind: string; permission_mode?: string | null; model?: string | null; effort?: string | null; effective?: EffectiveSettings | null },
  opts: Options,
): EffectiveSettings {
  if (t.effective) return t.effective;
  const d = defaultsFor(opts, t.kind);
  const pick = (f: SettingField): Resolved => {
    const own = t[f];
    if (own) return { value: own, source: 'task' };
    return d?.[f] ?? { value: f === 'permission_mode' ? 'manual' : null, source: 'default' };
  };
  return { permission_mode: pick('permission_mode'), model: pick('model'), effort: pick('effort') };
}

/** Compact chip text, e.g. "auto", "sonnet", "effort low". */
export function chipText(f: SettingField, r: Resolved, opts: Options): string {
  const v = valueLabel(f, r.value, opts);
  if (f === 'effort') return r.value == null ? 'effort: default' : `effort ${v}`;
  if (f === 'model') return r.value == null ? 'model: default' : v;
  return v.toLowerCase();
}

export function chipTitle(f: SettingField, r: Resolved, opts?: Options, b?: Backend | null): string {
  const v = r.value ?? (opts ? backendDefault(f, opts, b) : 'Claude Code default');
  const src = r.source === 'default' && b?.vendor === 'open_ai'
    ? 'not set in orochi; Codex uses its own default (your ~/.codex config or the model\'s)'
    : SOURCE_LABEL[r.source];
  return `${FIELD_NAME[f]}: ${v} (${src}) — click to change`;
}

/** Models matching what is typed: suggestions first, then free text as its own entry. */
export function modelChoices(opts: Options, query: string): Array<{ value: string; free: boolean }> {
  const q = query.trim();
  const ql = q.toLowerCase();
  const out = opts.suggested_models.filter((m) => !ql || m.toLowerCase().includes(ql)).map((value) => ({ value, free: false }));
  if (q && !opts.suggested_models.includes(q)) out.push({ value: q, free: true });
  return out;
}

export interface SettingsDraft {
  /** '' = use the default. */
  permission_mode: string;
  model: string;
  effort: string;
}

/** Fields for POST /api/tasks: only what was explicitly chosen. */
export function createFields(d: SettingsDraft): Partial<Record<SettingField, string>> {
  const out: Partial<Record<SettingField, string>> = {};
  if (d.permission_mode) out.permission_mode = d.permission_mode;
  if (d.model.trim()) out.model = d.model.trim();
  if (d.effort) out.effort = d.effort;
  return out;
}

/** Body for PATCH /api/tasks/:id: `null` clears back to the default. */
export function patchBody(f: SettingField, value: string | null): Record<string, string | null> {
  const v = value == null ? null : value.trim();
  return { [f]: v === '' ? null : v };
}

/** Choices for a picker: the "Default (...)" entry first, then the allowed values. */
export function choicesFor(f: Exclude<SettingField, 'model'>, opts: Options, kind: string, b?: Backend | null): Array<{
  value: string | null; label: string; hint: string; risk: ModeRisk; enabled: boolean;
}> {
  const def = { value: null, label: defaultLabel(f, opts, kind, b), hint: 'use the configured default', risk: 'normal' as ModeRisk, enabled: true };
  if (f === 'effort') {
    return [def, ...opts.efforts.map((e) => ({ value: e, label: e, hint: '', risk: 'normal' as ModeRisk, enabled: true }))];
  }
  return [
    def,
    ...opts.permission_modes.map((m) => ({
      value: m.id,
      label: m.label,
      hint: m.risk === 'dangerous' && !m.enabled ? 'disabled: allow_bypass_permissions is off' : m.description,
      risk: m.risk,
      enabled: m.enabled && (m.risk !== 'dangerous' || opts.allow_bypass_permissions),
    })),
  ];
}
