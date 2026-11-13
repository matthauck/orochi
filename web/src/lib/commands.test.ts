import { describe, expect, it } from 'vitest';
import { COMMANDS, REGISTRY, bindings, currentPr, shortLabel } from './commands';
import { ui } from './app.svelte';

describe('command table', () => {
  it('every multi-key binding has a which-key label that fits (<= 20 chars)', () => {
    for (const b of bindings.filter((x) => x.keys.includes(' '))) {
      expect(REGISTRY.has(b.command), b.command).toBe(true);
      expect(shortLabel(b.command)!.length, b.command).toBeLessThanOrEqual(20);
    }
  });
  it('binds every command id it names, with no duplicate ids', () => {
    expect(new Set(COMMANDS.map((c) => c.id)).size).toBe(COMMANDS.length);
    for (const b of bindings) expect(REGISTRY.has(b.command), b.command).toBe(true);
  });
  it('run-command is palette-hidden, files finder needs a files view', () => {
    expect(REGISTRY.get('palette.commands')!.hidden).toBe(true);
    ui.taskId = null; ui.prRef = null;
    expect(REGISTRY.get('palette.files')!.when!()).toBe(false);
  });
  it('PR commands are not live on a task transcript', () => {
    ui.prRef = null; ui.taskId = 'T1'; ui.tab = 'transcript'; ui.focus = 'pane';
    expect(currentPr()).toBeNull();
    expect(REGISTRY.get('pr.address')!.when!()).toBe(false);
    expect(REGISTRY.get('pr.review')!.when!()).toBe(false);
    expect(REGISTRY.get('pr.workOn')!.when!()).toBe(false);
    ui.taskId = null;
  });
  it('space a is archive / unarchive, plain A is gone, ctrl-n is new task', () => {
    expect(bindings.some((b) => b.keys === 'A' || b.keys === 'space A')).toBe(false);
    expect(bindings.filter((b) => b.keys === 'space a' && !b.scope).map((b) => b.command)).toEqual(['task.archiveToggle']);
    expect(bindings.filter((b) => b.keys === 'space w').map((b) => b.command)).toEqual(['pr.workOn']);
    expect(bindings.find((b) => b.keys === 'ctrl-n')?.command).toBe('task.new');
  });
});

describe('Repos page', () => {
  it('space a / space d are Add / Discover repos there, and archive elsewhere', async () => {
    const { SequenceMatcher } = await import('./keymap');
    const k = () => new SequenceMatcher(bindings);
    const a = k(); a.feed('space', ['repos', 'pane']);
    expect(a.feed('a', ['repos', 'pane'])).toMatchObject({ command: 'repos.add' });
    const b = k(); b.feed('space', ['pane']);
    expect(b.feed('a', ['pane'])).toMatchObject({ command: 'task.archiveToggle' });
  });
});
