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
  it('space A is archive / unarchive, plain A is gone, ctrl-n is new task', () => {
    expect(bindings.some((b) => b.keys === 'A')).toBe(false);
    expect(bindings.filter((b) => b.keys === 'space A' && !b.scope).map((b) => b.command)).toEqual(['task.archiveToggle']);
    expect(bindings.filter((b) => b.keys === 'space w').map((b) => b.command)).toEqual(['pr.workOn']);
    expect(bindings.find((b) => b.keys === 'ctrl-n')?.command).toBe('task.new');
  });
});

describe('Repos page', () => {
  it('space a / space d are Add / Discover repos there, and space A archives', async () => {
    const { SequenceMatcher } = await import('./keymap');
    const k = () => new SequenceMatcher(bindings);
    const a = k(); a.feed('space', ['repos', 'pane']);
    expect(a.feed('a', ['repos', 'pane'])).toMatchObject({ command: 'repos.add' });
    const b = k(); b.feed('space', ['pane']);
    expect(b.feed('A', ['pane'])).toMatchObject({ command: 'task.archiveToggle' });
  });
});

describe('Report tab', () => {
  it('c comments and e asks for a change there, while c stays the diff comment key on the Diff tab', async () => {
    const { SequenceMatcher } = await import('./keymap');
    const m = new SequenceMatcher(bindings);
    expect(m.feed('c', ['report', 'pane'])).toMatchObject({ command: 'report.comment' });
    expect(m.feed('e', ['report', 'pane'])).toMatchObject({ command: 'report.change' });
    expect(m.feed('c', ['diff', 'pane'])).toMatchObject({ command: 'diff.comment' });
    // A focused comment card under a report item keeps its own keys.
    expect(m.feed('e', ['comment', 'report', 'pane'])).toMatchObject({ command: 'comment.edit' });
  });
  it('ctrl-enter sends pending comments on report items when no response waits', async () => {
    const { store } = await import('./app.svelte');
    ui.prRef = null; ui.taskId = 'TR'; ui.tab = 'report'; ui.focus = 'pane';
    store.report['TR'] = [];
    store.comments['TR'] = [];
    expect(REGISTRY.get('report.send')!.when!()).toBe(false);
    store.comments['TR'] = [{
      id: 'C1', task_id: 'TR', anchor: { snapshot: 'live', turn: null, path: '', start_line: 1, end_line: 1, side: 'new' }, quote: ['t'],
      body: 'b', status: 'pending', reply_to: null, author: 'user', created_at: '0', sent_at: null, sent_in_turn: null, outdated: false,
      lines_changed_since_sent: false, current_start_line: 1, current_end_line: 1, report_item: 'I1', reactions: [],
    }];
    expect(REGISTRY.get('report.send')!.when!()).toBe(true);
    delete store.comments['TR'];
    delete store.report['TR'];
    ui.taskId = null;
  });
});
