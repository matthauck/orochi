import { describe, expect, it } from 'vitest';
import {
  effortsFor,
  FULL_CAPS, can, capsForModel, capsOf, chipModels, groupByVendor, modelTitle, modelVendor, resolveModel, vendorDefaultModel, harnessFor, modeAllowed, modelChoicesFor, modelSuggestions, nextMode, pickerModels, vendorLock, vendorOf,
} from './capabilities';
import { FALLBACK_OPTIONS, type Options } from './taskSettings';
import { CLAUDE_CAPS, CODEX_CAPS, MOCK_OPTIONS } from './mocksettings';

const opts: Options = MOCK_OPTIONS;

describe('vendor', () => {
  it('mirrors the daemon', () => {
    expect(vendorOf('gpt-5')).toBe('open_ai');
    expect(vendorOf('o3-mini')).toBe('open_ai');
    expect(vendorOf('codex-mini')).toBe('open_ai');
    expect(vendorOf('opus')).toBe('anthropic');
    expect(vendorOf('claude-opus-4-1')).toBe('anthropic');
    expect(vendorOf('')).toBe('anthropic');
    expect(vendorOf('ollama')).toBe('anthropic');
  });
  it('maps vendors to harnesses and locks tasks with a harness', () => {
    expect(harnessFor('open_ai')).toBe('codex');
    expect(harnessFor('anthropic')).toBe('claude');
    expect(vendorLock({})).toBeNull();
    expect(vendorLock({ harness: 'codex' })).toBe('open_ai');
    expect(vendorLock({ harness: 'claude-tmux' })).toBe('anthropic');
  });
});

describe('capabilities', () => {
  it('prefers the task, then its harness, then everything', () => {
    expect(capsOf({ capabilities: CODEX_CAPS }, opts)).toBe(CODEX_CAPS);
    expect(capsOf({ harness: 'codex' }, opts)).toBe(CODEX_CAPS);
    expect(capsOf({ harness: 'unknown' }, opts)).toBe(FULL_CAPS);
    expect(capsOf(undefined, FALLBACK_OPTIONS)).toBe(FULL_CAPS);
  });
  it('can() gates a feature', () => {
    expect(can({ harness: 'codex' }, 'rewind', opts)).toBe(false);
    expect(can({ harness: 'claude' }, 'rewind', opts)).toBe(true);
    expect(can({ harness: 'codex' }, 'inline_images', opts)).toBe(false);
  });
  it('a new task follows its model: codex for OpenAI, claude otherwise, default when blank', () => {
    expect(capsForModel('gpt-5', opts)).toBe(CODEX_CAPS);
    expect(capsForModel('opus', opts)).toBe(CLAUDE_CAPS);
    expect(capsForModel('', opts)).toBe(CLAUDE_CAPS);
    const gptDefault: Options = { ...opts, defaults: { work: { ...opts.defaults.work, model: { value: 'gpt-5', source: 'global' } } } };
    expect(capsForModel('', gptDefault)).toBe(CODEX_CAPS);
  });
  it('modes: plan needs plan_mode, others must be listed', () => {
    expect(modeAllowed(CODEX_CAPS, 'plan')).toBe(false);
    expect(modeAllowed(CODEX_CAPS, 'dontAsk')).toBe(false);
    expect(modeAllowed(CODEX_CAPS, 'auto')).toBe(true);
    expect(modeAllowed(CLAUDE_CAPS, 'plan')).toBe(true);
  });
  it('the mode cycle skips unsupported modes and recovers from an unsupported current one', () => {
    const order = ['manual', 'acceptEdits', 'plan', 'auto', 'dontAsk'];
    expect(nextMode(CODEX_CAPS, order, 'acceptEdits')).toBe('auto');
    expect(nextMode(CODEX_CAPS, order, 'auto')).toBe('manual');
    expect(nextMode(CODEX_CAPS, order, 'plan')).toBe('manual');
    expect(nextMode({ ...CODEX_CAPS, permission_modes: [] }, order, 'manual')).toBeNull();
  });
});

describe('model picker', () => {
  it('groups the catalog by vendor, Anthropic first', () => {
    const g = groupByVendor(modelChoicesFor(opts, '', null));
    expect(g.map((x) => x.label)).toEqual(['Anthropic', 'OpenAI']);
    expect(g[1].items.map((m) => m.value)).toEqual(['gpt-5-codex', 'gpt-5']);
  });
  it('a locked task only offers its own vendor', () => {
    expect(pickerModels(opts, 'open_ai').every((m) => m.vendor === 'open_ai')).toBe(true);
    expect(modelChoicesFor(opts, '', 'anthropic').map((c) => c.value)).toEqual(['fable', 'opus', 'sonnet', 'haiku']);
  });
  it('free text is kept, but not for the other vendor when locked', () => {
    expect(modelChoicesFor(opts, 'claude-opus-4-1', null)).toEqual([{ value: 'claude-opus-4-1', label: 'claude-opus-4-1', vendor: 'anthropic', free: true }]);
    expect(modelChoicesFor(opts, 'gpt-6', 'open_ai').map((c) => c.value)).toEqual(['gpt-6']);
    expect(modelChoicesFor(opts, 'gpt-6', 'anthropic')).toEqual([]);
  });
  it('filters by label too, and falls back to suggestions on an older daemon', () => {
    expect(modelChoicesFor(opts, 'codex', null).map((c) => c.value)).toEqual(['gpt-5-codex', 'codex']);
    const old: Options = { ...FALLBACK_OPTIONS };
    expect(modelChoicesFor(old, '', null).map((c) => c.value)).toEqual(['fable', 'opus', 'sonnet', 'haiku']);
  });
});

describe('family aliases', () => {
  const luna: Options = {
    ...opts,
    models: [
      { id: 'opus', label: 'Opus', vendor: 'anthropic', description: 'Frontier Claude.' },
      { id: 'haiku', label: 'Haiku', vendor: 'anthropic' },
      { id: 'gpt-6-luna', label: 'GPT-6-Luna', vendor: 'open_ai', description: 'Fast.' },
      { id: 'gpt-5.6-luna', label: 'GPT-5.6-Luna', vendor: 'open_ai' },
      { id: 'gpt-6', label: 'GPT-6', vendor: 'open_ai', is_default: true },
      { id: 'luna', label: 'Luna', vendor: 'open_ai', alias_of: 'gpt-6-luna', description: 'Fast.' },
    ],
  };
  it('resolve to the newest model and its vendor', () => {
    expect(resolveModel(luna, ' Luna ')).toBe('gpt-6-luna');
    expect(resolveModel(luna, 'opus')).toBe('opus');
    expect(modelVendor(luna, 'luna')).toBe('open_ai');
    expect(modelVendor(luna, 'sonnet')).toBe('anthropic');
    expect(capsForModel('luna', { ...luna, harness_capabilities: { codex: CODEX_CAPS } })).toBe(CODEX_CAPS);
  });
  it('chips show one vendor: aliases first, versioned family members left out', () => {
    expect(chipModels(luna, 'open_ai').map((c) => c.value)).toEqual(['luna', 'gpt-6']);
    expect(chipModels(luna, 'anthropic').map((c) => c.value)).toEqual(['opus', 'haiku']);
  });
  it("switching vendor picks the backend's default, by its alias when one names it", () => {
    expect(vendorDefaultModel(luna, 'open_ai')).toBe('gpt-6');
    const lunaDefault: Options = { ...luna, models: luna.models!.map((m) => ({ ...m, is_default: m.id === 'gpt-6-luna' })) };
    expect(vendorDefaultModel(lunaDefault, 'open_ai')).toBe('luna');
    expect(vendorDefaultModel(luna, 'anthropic')).toBeNull();
  });
  it('titles say what a model is for and what an alias stands for', () => {
    expect(modelTitle(luna, 'luna')).toBe('luna → gpt-6-luna: Fast.');
    expect(modelTitle(luna, 'opus')).toBe('opus: Frontier Claude.');
    expect(modelTitle(luna, 'haiku')).toBe('haiku');
    expect(modelTitle(luna, 'nope')).toBe('nope');
  });
});

describe('modelSuggestions', () => {
  it('completes typed text from the catalog, prefix matches first', () => {
    expect(modelSuggestions(opts, 'o', null).map((c) => c.value)[0]).toBe('opus');
    expect(modelSuggestions(opts, 'gpt', null).map((c) => c.value)).toEqual(['gpt-5-codex', 'gpt-5']);
    expect(modelSuggestions(opts, 'codex', null).map((c) => c.value)).toEqual(['gpt-5-codex']);
  });
  it('offers nothing for blank text, an exact id or a free name', () => {
    expect(modelSuggestions(opts, ' ', null)).toEqual([]);
    expect(modelSuggestions(opts, 'opus', null)).toEqual([]);
    expect(modelSuggestions(opts, 'claude-opus-4-1', null)).toEqual([]);
    expect(modelSuggestions(opts, 'gpt', 'anthropic')).toEqual([]);
  });
});

describe('effortsFor', () => {
  const opts: Options = {
    ...FALLBACK_OPTIONS,
    models: [
      { id: 'gpt-big', label: 'Big', vendor: 'open_ai', efforts: ['low', 'high', 'ultra'] },
      { id: 'gpt-plain', label: 'Plain', vendor: 'open_ai' },
    ],
  };
  it("offers the model's own efforts when known, else the harness's list", () => {
    expect(effortsFor(opts, CODEX_CAPS, 'gpt-big')).toEqual(['low', 'high', 'ultra']);
    expect(effortsFor(opts, CODEX_CAPS, 'gpt-plain')).toEqual(opts.efforts.filter((e) => CODEX_CAPS.efforts.includes(e)));
    expect(effortsFor(opts, CLAUDE_CAPS, null)).toEqual(opts.efforts);
  });
});
