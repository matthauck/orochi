import { describe, expect, it } from 'vitest';
import {
  AUTO_NOTE, FALLBACK_OPTIONS, backendDefault, chipText, chipTitle, choicesFor, createFields, defaultLabel, effectiveOf, modeRisk, modelChoices, patchBody,
  type Options,
} from './taskSettings';

const opts: Options = {
  ...FALLBACK_OPTIONS,
  defaults: {
    work: {
      permission_mode: { value: 'manual', source: 'global' },
      model: { value: 'sonnet', source: 'global' },
      effort: { value: null, source: 'default' },
    },
    review: {
      permission_mode: { value: 'plan', source: 'kind' },
      model: { value: 'sonnet', source: 'global' },
      effort: { value: 'low', source: 'kind' },
    },
  },
};

describe('default labels', () => {
  it('names the configured default per task kind', () => {
    expect(defaultLabel('model', opts, 'work')).toBe('Default (sonnet)');
    expect(defaultLabel('effort', opts, 'work')).toBe("Default (Claude Code default)");
    expect(defaultLabel('permission_mode', opts, 'review')).toBe('Default (Plan)');
    expect(defaultLabel('effort', opts, 'review')).toBe('Default (low)');
  });
  it('falls back to work defaults, and to claude when nothing is known', () => {
    expect(defaultLabel('model', opts, 'scratch')).toBe('Default (sonnet)');
    expect(defaultLabel('model', FALLBACK_OPTIONS, 'work')).toBe("Default (Claude Code default)");
  });
});

describe('backend defaults', () => {
  const withAstra: Options = {
    ...opts,
    models: [
      { id: 'gpt-6-astra', label: 'GPT-6-Astra', vendor: 'open_ai', default_effort: 'high' },
      { id: 'astra', label: 'Astra', vendor: 'open_ai', alias_of: 'gpt-6-astra', default_effort: 'high' },
      { id: 'gpt-6', label: 'GPT-6', vendor: 'open_ai' },
    ],
  };
  const codex = (model: string | null) => ({ vendor: 'open_ai' as const, model });
  it("a Codex task's unset effort is the model's own default, not Claude Code's", () => {
    expect(defaultLabel('effort', withAstra, 'work', codex('gpt-6-astra'))).toBe('Default (high, Codex default)');
    expect(defaultLabel('effort', withAstra, 'work', codex('Astra'))).toBe('Default (high, Codex default)');
    expect(defaultLabel('effort', withAstra, 'work', codex('gpt-6'))).toBe('Default (Codex default)');
    expect(backendDefault('model', withAstra, codex(null))).toBe('Codex default');
    expect(choicesFor('effort', withAstra, 'work', codex('gpt-6-astra'))[0].label).toBe('Default (high, Codex default)');
  });
  it('a configured default still wins, and claude stays the fallback', () => {
    expect(defaultLabel('effort', opts, 'review', codex('gpt-6-astra'))).toBe('Default (low)');
    expect(defaultLabel('effort', withAstra, 'work', { vendor: 'anthropic', model: 'opus' })).toBe('Default (Claude Code default)');
  });
  it('the chip title names the backend that picks', () => {
    const r = { value: null, source: 'default' as const };
    expect(chipTitle('effort', r, withAstra, codex('gpt-6-astra'))).toContain('high, Codex default (not set in orochi; Codex uses');
    expect(chipTitle('effort', r)).toContain('Claude Code default (not set in orochi; claude uses');
  });
});

describe('effectiveOf', () => {
  it('prefers the server-resolved block', () => {
    const eff = { permission_mode: { value: 'auto', source: 'task' as const }, model: { value: null, source: 'default' as const }, effort: { value: null, source: 'default' as const } };
    expect(effectiveOf({ kind: 'work', effective: eff }, opts)).toBe(eff);
  });
  it('computes task > defaults client-side otherwise', () => {
    const e = effectiveOf({ kind: 'review', model: 'haiku' }, opts);
    expect(e.model).toEqual({ value: 'haiku', source: 'task' });
    expect(e.permission_mode).toEqual({ value: 'plan', source: 'kind' });
    expect(effectiveOf({ kind: 'work' }, FALLBACK_OPTIONS).permission_mode.value).toBe('manual');
  });
});

describe('chips', () => {
  it('renders compact text', () => {
    expect(chipText('permission_mode', { value: 'acceptEdits', source: 'task' }, opts)).toBe('accept edits');
    expect(chipText('model', { value: 'haiku', source: 'task' }, opts)).toBe('haiku');
    expect(chipText('model', { value: null, source: 'default' }, opts)).toBe('model: default');
    expect(chipText('effort', { value: 'xhigh', source: 'task' }, opts)).toBe('effort xhigh');
  });
  it('flags risk', () => {
    expect(modeRisk('auto', opts)).toBe('auto');
    expect(modeRisk('bypassPermissions', opts)).toBe('dangerous');
    expect(modeRisk('plan', opts)).toBe('normal');
  });
});

describe('model combobox', () => {
  it('filters suggestions and offers free text', () => {
    expect(modelChoices(opts, '').map((c) => c.value)).toEqual(['fable', 'opus', 'sonnet', 'haiku']);
    expect(modelChoices(opts, 'son').map((c) => c.value)).toEqual(['sonnet', 'son']);
    expect(modelChoices(opts, 'claude-opus-4-1')).toEqual([{ value: 'claude-opus-4-1', free: true }]);
    expect(modelChoices(opts, 'haiku')).toEqual([{ value: 'haiku', free: false }]);
  });
});

describe('request bodies', () => {
  it('createFields only includes explicit choices', () => {
    expect(createFields({ permission_mode: '', model: ' ', effort: '' })).toEqual({});
    expect(createFields({ permission_mode: 'auto', model: ' haiku ', effort: 'low' })).toEqual({ permission_mode: 'auto', model: 'haiku', effort: 'low' });
  });
  it('patchBody clears with null', () => {
    expect(patchBody('model', null)).toEqual({ model: null });
    expect(patchBody('effort', 'max')).toEqual({ effort: 'max' });
    expect(patchBody('model', '  ')).toEqual({ model: null });
  });
});

describe('picker choices', () => {
  it('lists default first, bypass disabled unless allowed', () => {
    const c = choicesFor('permission_mode', opts, 'work');
    expect(c[0]).toMatchObject({ value: null, label: 'Default (Manual)' });
    expect(c.find((x) => x.value === 'bypassPermissions')).toMatchObject({ enabled: false, risk: 'dangerous' });
    const allowed: Options = { ...opts, allow_bypass_permissions: true, permission_modes: opts.permission_modes.map((m) => ({ ...m, enabled: true })) };
    expect(choicesFor('permission_mode', allowed, 'work').find((x) => x.value === 'bypassPermissions')?.enabled).toBe(true);
    expect(choicesFor('effort', opts, 'work').map((x) => x.value)).toEqual([null, 'low', 'medium', 'high', 'xhigh', 'max']);
  });
  it('auto copy says blocked actions are denied', () => {
    expect(AUTO_NOTE()).toMatch(/denied/);
    expect(AUTO_NOTE()).toMatch(/classifier/);
  });
});
