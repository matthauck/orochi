// What a task's backend can do, so the UI hides what it cannot (docs/api.md: `harness_capabilities`,
// TaskView `capabilities`). The user picks a model; the model's vendor picks the harness.

import { defaultsFor, FALLBACK_OPTIONS, type HarnessCapabilities, type ModelInfo, type Options, type Vendor } from './taskSettings';

export type Feature =
  | 'rewind' | 'fork' | 'slash_commands' | 'sub_work' | 'stop_task' | 'background' | 'plan_mode' | 'rate_limits' | 'inline_images';

/** Mirror of orochi_core::models::vendor_of. */
export function vendorOf(model: string | null | undefined): Vendor {
  const m = (model ?? '').trim().toLowerCase();
  if (m.startsWith('gpt-') || m.startsWith('codex-') || /^o\d/.test(m)) return 'open_ai';
  return 'anthropic';
}

/** The model `model` names: a catalog family alias (`luna`, any case) becomes the model it stands for now. */
export function resolveModel(opts: Options, model: string): string {
  const m = model.trim();
  const ml = m.toLowerCase();
  return opts.models?.find((x) => x.alias_of && x.id.toLowerCase() === ml)?.alias_of ?? m;
}

/** The vendor of `model`, family aliases included (`luna` is OpenAI's). */
export const modelVendor = (opts: Options, model: string | null | undefined): Vendor => vendorOf(resolveModel(opts, model ?? ''));

export const VENDOR_LABEL: Record<Vendor, string> = { anthropic: 'Anthropic', open_ai: 'OpenAI' };

/** The harness a vendor's tasks run under (a claude-tmux task is Anthropic's too). */
export const harnessFor = (v: Vendor): string => (v === 'open_ai' ? 'codex' : 'claude');
export const vendorOfHarness = (h: string): Vendor => (h === 'codex' ? 'open_ai' : 'anthropic');

/** Everything on: used when the daemon does not say (older daemon, harness not registered). */
export const FULL_CAPS: HarnessCapabilities = {
  rewind: true, fork: true, slash_commands: true, sub_work: true, stop_task: true, background: true, plan_mode: true,
  efforts: FALLBACK_OPTIONS.efforts, rate_limits: true, inline_images: true,
  permission_modes: FALLBACK_OPTIONS.permission_modes.map((m) => m.id),
};

type TaskCaps = { harness?: string; capabilities?: HarnessCapabilities };

/** Capabilities of an existing task: its own, else its harness's from the options, else everything. */
export function capsOf(task: TaskCaps | null | undefined, opts: Options): HarnessCapabilities {
  if (task?.capabilities) return task.capabilities;
  if (task?.harness && opts.harness_capabilities?.[task.harness]) return opts.harness_capabilities[task.harness];
  return FULL_CAPS;
}

/** Capabilities a new task will have, from the model it will run (blank = the configured default). */
export function capsForModel(model: string, opts: Options): HarnessCapabilities {
  const m = model.trim() || defaultsFor(opts, 'work')?.model.value || '';
  return opts.harness_capabilities?.[harnessFor(modelVendor(opts, m))] ?? FULL_CAPS;
}

export function can(task: TaskCaps | null | undefined, f: Feature, opts: Options): boolean {
  return capsOf(task, opts)[f];
}

/** Permission modes to offer: the ones the backend supports, always keeping `current` so it shows as is. */
export function modeAllowed(caps: HarnessCapabilities, id: string): boolean {
  return caps.permission_modes.includes(id) && (id !== 'plan' || caps.plan_mode);
}

/** The next mode in `order` the backend supports (a cycle). An unsupported current mode starts from the first supported one. */
export function nextMode(caps: HarnessCapabilities, order: readonly string[], current: string): string | null {
  const ok = order.filter((id) => modeAllowed(caps, id));
  if (!ok.length) return null;
  const i = ok.indexOf(current);
  return ok[(i + 1) % ok.length] ?? null;
}

/** The model list for a picker: the catalog (else suggestions as Anthropic), restricted to `vendor` when locked. */
export function pickerModels(opts: Options, lock: Vendor | null): ModelInfo[] {
  const all: ModelInfo[] = opts.models?.length
    ? opts.models
    : opts.suggested_models.map((id) => ({ id, label: id, vendor: 'anthropic' as Vendor }));
  return lock ? all.filter((m) => m.vendor === lock) : all;
}

/** The vendor a task is locked to once it has had a session (it has a harness). */
export const vendorLock = (task: { harness?: string } | null | undefined): Vendor | null =>
  task?.harness ? vendorOfHarness(task.harness) : null;

/**
 * The efforts to offer for `model` (blank / unlisted = the harness default's): the model's own list when the catalog
 * has one, else the harness capability list `caps` (always filtered to what the daemon accepts at all).
 */
export function effortsFor(opts: Options, caps: HarnessCapabilities, model: string | null | undefined): string[] {
  const own = model ? opts.models?.find((m) => m.id === model)?.efforts : undefined;
  return own?.length ? own : opts.efforts.filter((e) => caps.efforts.includes(e));
}

export const LOCK_HINT = 'Switching vendor means a new task.';

export interface ModelChoice {
  value: string;
  label: string;
  vendor: Vendor;
  /** Typed text that is not in the catalog (a full model name). */
  free: boolean;
}

/** Catalog models matching `query` (id or label), then the typed text as a free entry. A locked task offers only its vendor. */
export function modelChoicesFor(opts: Options, query: string, lock: Vendor | null): ModelChoice[] {
  const q = query.trim();
  const ql = q.toLowerCase();
  const list = pickerModels(opts, lock);
  const out: ModelChoice[] = list
    .filter((m) => !ql || m.id.toLowerCase().includes(ql) || m.label.toLowerCase().includes(ql))
    .map((m) => ({ value: m.id, label: m.label, vendor: m.vendor, free: false }));
  if (q && !all(opts).some((m) => m.id === q) && (!lock || vendorOf(q) === lock)) {
    out.push({ value: q, label: q, vendor: vendorOf(q), free: true });
  }
  return out;
}

const all = (opts: Options) => pickerModels(opts, null);

/**
 * Autocomplete for a typed model name: catalog models whose id or label contains `typed` (ids and labels that start
 * with it first), at most `max`. Nothing for blank text or text that already is a catalog id.
 */
export function modelSuggestions(opts: Options, typed: string, lock: Vendor | null, max = 8): ModelChoice[] {
  const q = typed.trim().toLowerCase();
  if (!q || all(opts).some((m) => m.id.toLowerCase() === q)) return [];
  const starts = (c: ModelChoice) => c.value.toLowerCase().startsWith(q) || c.label.toLowerCase().startsWith(q);
  const hits = modelChoicesFor(opts, typed, lock).filter((c) => !c.free);
  return [...hits.filter(starts), ...hits.filter((c) => !starts(c))].slice(0, max);
}

/**
 * The quick-pick chips for `vendor`: family aliases first (`opus`, `luna`), then the models no alias covers. A
 * versioned model of an aliased family (`gpt-5.6-luna`) stays out: typing its name still finds it.
 */
export function chipModels(opts: Options, vendor: Vendor): ModelChoice[] {
  const list = pickerModels(opts, vendor);
  const families = list.filter((m) => m.alias_of).map((m) => m.id.toLowerCase());
  const covered = (id: string) => families.some((f) => new RegExp(`^gpt-[\\d.]+-${f}$`).test(id.toLowerCase()));
  const chip = (m: ModelInfo): ModelChoice => ({ value: m.id, label: m.label, vendor: m.vendor, free: false });
  return [...list.filter((m) => m.alias_of).map(chip), ...list.filter((m) => !m.alias_of && !covered(m.id)).map(chip)];
}

/**
 * The backend's own default model for `vendor` (Codex's), as the alias that names it now when there is one, so its
 * chip shows as picked. `null` when the catalog marks none.
 */
export function vendorDefaultModel(opts: Options, vendor: Vendor): string | null {
  const list = pickerModels(opts, vendor);
  const def = list.find((m) => m.is_default && !m.alias_of);
  if (!def) return null;
  return list.find((m) => m.alias_of === def.id)?.id ?? def.id;
}

/** Hover text for a model: what it is for, and what an alias stands for now. */
export function modelTitle(opts: Options, id: string): string {
  const m = opts.models?.find((x) => x.id === id);
  if (!m) return id;
  const head = m.alias_of ? `${m.id} → ${m.alias_of}` : m.id;
  return m.description ? `${head}: ${m.description}` : head;
}

/** Group choices by vendor, Anthropic first; empty groups are dropped. */
export function groupByVendor(choices: ModelChoice[]): Array<{ vendor: Vendor; label: string; items: ModelChoice[] }> {
  return (['anthropic', 'open_ai'] as Vendor[])
    .map((vendor) => ({ vendor, label: VENDOR_LABEL[vendor], items: choices.filter((c) => c.vendor === vendor) }))
    .filter((g) => g.items.length);
}
