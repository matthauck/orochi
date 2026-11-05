// Central command registry: every action is a named command with an id; keys are just bindings (keymap.ts).

import {
  api, currentTask, decide, diffCtl, discoverRepos, focusedPermissionId, interrupt, items, markDone,
  openPalette, openTask, setListMode, setTab, startNewTask, toast, toggleLayout, ui,
} from './app.svelte';
import { DEFAULT_BINDINGS, type Binding } from './keymap';
import type { ListMode } from './lists';

export interface Command {
  id: string;
  title: string;
  category: string;
  /** Hide from palette (still bindable). */
  hidden?: boolean;
  when?: () => boolean;
  run: () => void | Promise<void>;
}

const hasTask = () => !!ui.taskId;
const inDiff = () => !!ui.taskId && ui.tab === 'diff';

function move(delta: number) {
  if (ui.focus === 'pane') {
    document.querySelector<HTMLElement>('[data-scroll]')?.scrollBy({ top: delta * 90, behavior: 'smooth' });
    return;
  }
  const n = items().length;
  if (n) ui.cursor = Math.max(0, Math.min(n - 1, ui.cursor + delta));
  scrollCursorIntoView();
}
function jump(end: boolean) {
  if (ui.focus === 'pane') {
    const el = document.querySelector<HTMLElement>('[data-scroll]');
    el?.scrollTo({ top: end ? el.scrollHeight : 0 });
    return;
  }
  const n = items().length;
  ui.cursor = end ? Math.max(0, n - 1) : 0;
  scrollCursorIntoView();
}
function scrollCursorIntoView() {
  queueMicrotask(() => document.querySelector('[data-cursor="true"]')?.scrollIntoView({ block: 'nearest' }));
}

function turnStep(dir: 1 | -1) {
  const t = currentTask();
  if (!t || t.turn_count === 0) return toast('No turns yet');
  ui.tab = 'diff';
  if (ui.diff.mode !== 'turn') {
    ui.diff = { ...ui.diff, mode: 'turn', turn: dir === 1 ? 1 : t.turn_count };
    return;
  }
  ui.diff.turn = Math.max(1, Math.min(t.turn_count, ui.diff.turn + dir));
}

const diffMode = (mode: 'whole' | 'seen') => () => {
  ui.tab = 'diff';
  ui.diff.mode = mode;
};

export const COMMANDS: Command[] = [
  { id: 'palette.open', title: 'Command palette', category: 'Global', hidden: true, run: () => openPalette('all') },
  { id: 'palette.commands', title: 'Run command…', category: 'Global', run: () => openPalette('commands') },
  { id: 'palette.tasks', title: 'Find task…', category: 'Global', run: () => openPalette('tasks') },
  { id: 'palette.repos', title: 'Repo picker (new task in repo)…', category: 'Global', run: () => openPalette('repos') },
  { id: 'palette.prs', title: 'Find PR… (M3)', category: 'Global', run: () => toast('PR inbox arrives in M3') },
  { id: 'palette.files', title: 'Find file in current task…', category: 'Global', when: hasTask, run: () => openPalette('files') },
  { id: 'help.toggle', title: 'Show keybindings', category: 'Global', run: () => (ui.help = !ui.help) },
  { id: 'list.filter', title: 'Filter list', category: 'List', run: () => { ui.focus = 'list'; ui.mobilePane = false; document.querySelector<HTMLInputElement>('[data-filter]')?.focus(); } },

  ...(['inbox', 'tasks', 'board', 'tree'] as ListMode[]).map(
    (m): Command => ({
      id: m === 'tasks' ? 'view.tasks' : `view.${m}`,
      title: { inbox: 'Inbox', tasks: 'All tasks', board: 'Board (by turn)', tree: 'Tree (by repo)' }[m],
      category: 'View',
      run: () => { setListMode(m); ui.focus = 'list'; ui.mobilePane = false; },
    }),
  ),

  { id: 'nav.down', title: 'Move down', category: 'Navigate', hidden: true, run: () => move(1) },
  { id: 'nav.up', title: 'Move up', category: 'Navigate', hidden: true, run: () => move(-1) },
  { id: 'nav.top', title: 'Go to top', category: 'Navigate', run: () => jump(false) },
  { id: 'nav.bottom', title: 'Go to bottom', category: 'Navigate', run: () => jump(true) },
  {
    id: 'task.open', title: 'Open task', category: 'Navigate', hidden: true,
    when: () => ui.focus === 'list' && !!items()[ui.cursor]?.taskId,
    run: () => openTask(items()[ui.cursor].taskId!),
  },
  { id: 'task.new', title: 'New task…', category: 'Task', run: () => startNewTask() },
  { id: 'pane.back', title: 'Back to list', category: 'Navigate', hidden: true,
    when: () => ui.focus === 'pane' || ui.mobilePane,
    run: () => { ui.focus = 'list'; ui.mobilePane = false; } },

  { id: 'tab.transcript', title: 'Tab: Transcript', category: 'Task', when: hasTask, run: () => setTab('transcript') },
  { id: 'tab.diff', title: 'Tab: Diff', category: 'Task', when: hasTask, run: () => setTab('diff') },
  { id: 'tab.pr', title: 'Tab: PR', category: 'Task', when: hasTask, run: () => setTab('pr') },

  {
    id: 'composer.focus', title: 'Write a message to the agent', category: 'Task', when: hasTask,
    run: () => { ui.tab = 'transcript'; ui.focus = 'pane'; ui.mobilePane = true; ui.composerTick++; },
  },
  { id: 'permission.allow', title: 'Approve permission', category: 'Task', when: () => !!focusedPermissionId(), run: () => void decide(focusedPermissionId()!, 'allow') },
  { id: 'permission.allowAlways', title: 'Approve permission and remember for this task', category: 'Task', when: () => !!focusedPermissionId(), run: () => void decide(focusedPermissionId()!, 'allow', true) },
  { id: 'permission.deny', title: 'Deny permission', category: 'Task', when: () => !!focusedPermissionId(), run: () => void decide(focusedPermissionId()!, 'deny') },
  {
    id: 'task.interrupt', title: 'Interrupt the agent', category: 'Task',
    when: () => hasTask() && !window.getSelection()?.toString(),
    run: () => void interrupt(ui.taskId!),
  },
  { id: 'task.done', title: 'Mark done and release slot', category: 'Task', when: () => !!(ui.taskId ?? items()[ui.cursor]?.taskId), run: () => void markDone((ui.focus === 'list' ? items()[ui.cursor]?.taskId : null) ?? ui.taskId!) },
  { id: 'task.snooze', title: 'Snooze (not implemented until M3)', category: 'Task', run: () => toast('Snooze is not implemented yet') },
  { id: 'repo.discover', title: 'Discover repos', category: 'Repos', run: () => void discoverRepos() },
  { id: 'repo.add', title: 'Add repo by URL…', category: 'Repos', run: () => startNewTask() },

  { id: 'diff.prevTurn', title: 'Diff: previous turn', category: 'Diff', when: hasTask, run: () => turnStep(-1) },
  { id: 'diff.nextTurn', title: 'Diff: next turn', category: 'Diff', when: hasTask, run: () => turnStep(1) },
  { id: 'diff.prevFile', title: 'Diff: previous file', category: 'Diff', when: inDiff, run: () => diffCtl.prevFile?.() },
  { id: 'diff.nextFile', title: 'Diff: next file', category: 'Diff', when: inDiff, run: () => diffCtl.nextFile?.() },
  { id: 'diff.prevHunk', title: 'Diff: previous hunk', category: 'Diff', when: inDiff, run: () => diffCtl.prevHunk?.() },
  { id: 'diff.nextHunk', title: 'Diff: next hunk', category: 'Diff', when: inDiff, run: () => diffCtl.nextHunk?.() },
  { id: 'diff.whole', title: 'Diff: whole change (base → live)', category: 'Diff', when: hasTask, run: diffMode('whole') },
  { id: 'diff.seen', title: 'Diff: since I looked', category: 'Diff', when: hasTask, run: diffMode('seen') },
  { id: 'diff.layout', title: 'Diff: toggle side-by-side / unified', category: 'Diff', run: toggleLayout },
  { id: 'diff.markSeen', title: 'Diff: mark as seen', category: 'Diff', when: hasTask, run: () => void api.markSeen(ui.taskId!).then(() => toast('Marked as seen')) },
  // M2 hooks (not implemented): diff.select (v), diff.comment (c), comments.send (ctrl-enter)
];

export const REGISTRY = new Map(COMMANDS.map((c) => [c.id, c]));

export function runCommand(id: string): boolean {
  const c = REGISTRY.get(id);
  if (!c || (c.when && !c.when())) return false;
  void c.run();
  return true;
}

/** Bindings, possibly user-overridden later via keys.toml. */
export const bindings: Binding[] = DEFAULT_BINDINGS;

export function keysFor(id: string): string[] {
  return bindings.filter((b) => b.command === id).map((b) => b.keys);
}
