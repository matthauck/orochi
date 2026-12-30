// Central command registry: every action is a named command with an id; keys are just bindings (keymap.ts).

import { transcriptCtl } from './transcriptwindow';
import { touchOnly } from './touch';
import { stepTargets } from './comments';
import { pendingCount } from './report';
import {
  api, cancelEditor, currentTask, installBazelPool, openClaudeLogin, openCodexLogin, openKeyUnlock, openRules, openRepos, openForge, toggleGroupByRepo, reloadRules, reloadConfig, decide, deleteComment, diffCtl, diffFreeze, diffNav, diffSel, discoverRepos, requestPruneWorktrees, paneFindCtl, prFilesCtl, closeFind, openFind, editComment,
  findComment, commentsFor, jumpToComment, focusedAuthor, focusedCommentId, focusedPermissionId, interrupt, items, stopBackground, backgroundTask, openAgent, closeAgent, listedSubagents, setSubTreeAuto, setSubTreeDone, subTree, subTreeOpen, toggleSubTree, steerAllQueued, openPalette, openPr,
  openSnoozePicker, openTask, pendingComments, pollNow, prFor, prForTask, navigate, closePane, paneOpen, cursorItem, moveCursor, toggleSubtasks, setCursor, replyToComment, sendComments,
  reportCtl, reportFor, sendReport, sendPending, sendShellToComposer, killShell, archiveTask, requestDelete, targetTask, terminalAllowed, toggleShowArchived, toggleShowResolved, unarchiveTask, setCommentStatus, setListMode, setPrTable, toggleCursorSection, setShowSnoozed, setTab, snoozeTarget, startPrTask, openOrStartPrTask, workOnPr,
  openSettingsPicker, toggleDesktopNotify, testDesktopNotify, setListHidden, startRename, startNewTask, store, toast, toggleLayout, toggleTag, ui, cyclePrSort, refreshPr, setPrSeen, isWatched, setPrWatch, requestDeclineReview, requestRemoveTeamRequest, snoozeClear, snoozeNow,
} from './app.svelte';
import { lockedKeys } from './keyunlock';
import { openTarget } from './nav';
import { pageRows } from './paging';
import { workSessionOf } from './headmeta';
import { canAddressPr, tasksForPr } from './prtasks';
import { queuedOf } from './interrupt';
import { foregroundCalls, runningBackgroundWork, subKindOf } from './subwork';
import { lastFinishedRun, runningRuns } from './shell';
import { reviewRequestActions } from './reviewrequest';
import { isLive, pinnedTurn, refsFor } from './diffmodel';
import { setTheme, toggleTheme } from './themestate.svelte';
import { DEFAULT_BINDINGS, formatKeys, type Binding, type Scope } from './keymap';
import { setTerm, type ListMode } from './lists';
import { profileCommands } from './host';
import { commandAllowedFor } from './scope';
import { points } from './rewind';
import { can, capsOf } from './capabilities';
import { terminalCtl } from './terminal';

export interface Command {
  id: string;
  title: string;
  /** Short name (<= ~20 chars) for the which-key popup and the help overlay; defaults to `title`. */
  label?: string;
  category: string;
  /** Hide from palette (still bindable). */
  hidden?: boolean;
  when?: () => boolean;
  run: () => void | Promise<void>;
}

const hasTask = () => !!ui.taskId;
/** The open task can be rewound: not done, has a message, and the agent is not working (the daemon says 409 then). */
const canRewind = () => {
  const t = ui.taskId ? store.tasks[ui.taskId] : undefined;
  return !!t && can(t, 'rewind', ui.options) && !t.done_at && t.agent_state !== 'running' && points(store.transcripts[t.id], true).length > 0;
};
/** The open task's backend supports `f` (true when no task is open). */
const cap = (f: Parameters<typeof can>[1]) => can(ui.taskId ? store.tasks[ui.taskId] : undefined, f, ui.options);
const canSet = () => !!ui.taskId && !store.tasks[ui.taskId]?.done_at;

/**
 * PR the PR commands act on: the list cursor's PR row (list focus), else the PR page open in the pane, else the
 * linked PR of the open task but only while its PR tab is showing (not on a task's transcript or diff).
 */
export function currentPr() {
  if (ui.focus === 'list') {
    const it = cursorItem();
    if (it?.pr) return prFor(it.pr);
  }
  if (ui.prRef) return prFor(ui.prRef);
  if (ui.taskId && ui.tab === 'pr') return prForTask(ui.taskId);
  return null;
}
/** The PR to open on the forge: `currentPr`, or the open task's linked PR from any tab. */
const forgePr = () => currentPr() ?? (ui.taskId ? prForTask(ui.taskId) : null);
/** Shown label for a command in which-key: its short `label`, else its title. */
export function shortLabel(id: string): string | undefined {
  const c = REGISTRY.get(id);
  return c ? (c.label ?? c.title) : undefined;
}
/** Focus the Repos page's add-by-URL input (opening the page first). */
function addRepoHere() {
  ui.reposAdd = true;
  ui.focus = 'pane';
  if (!ui.reposOpen) openRepos();
}
/** A PR's own page, or the PR tab of a task pane. */
const inPrView = () => !!ui.prRef || (!!ui.taskId && ui.tab === 'pr');
/** The work session of the PR open in the pane (what its WORK row links to). */
const openPrWork = () => (ui.prRef ? workSessionOf(tasksForPr(prFor(ui.prRef), store.tasks)) : null);
/** The turn the open task's diff is frozen at, or null (not frozen, or a view that can't pin to a turn). */
const frozenTurnOf = () => {
  const p = diffFreeze.pin;
  return p && p.task === ui.taskId && isLive(ui.diff) ? pinnedTurn(refsFor(ui.diff), p.turn) : null;
};
const inDiff = () => !!ui.taskId && ui.tab === 'diff';
/** A PR's Files changed tab is mounted (standalone PR page or a task's PR tab). */
const inPrFiles = () => inPrView() && ui.prTab === 'files' && !!prFilesCtl.nextFile;
/** The Diff tab or the PR Files tab: the views that share file tree / collapse / find commands. */
export const inFileView = () => (inDiff() ? !!diffCtl.nextFile : inPrFiles());
/** The handlers of whichever files view is showing. */
export const fileCtl = () => (inDiff() ? diffCtl : inPrFiles() ? prFilesCtl : null);
/**
 * A pane with fully rendered content is open and is not a diff view: ctrl-f / cmd-f searches its DOM text (PaneFind).
 * Decided from the tab state, not from the diff handlers, so it is stable while a diff view is still mounting.
 */
export const inDomFindView = () => {
  if (!(ui.taskId || ui.prRef || ui.rulesOpen || ui.reposOpen || ui.forgeOpen)) return false;
  if (inDiff()) return false;
  if (inPrView() && ui.prTab === 'files') return false;
  return true;
};
/** Any in-app find applies here: the diff find on the file views, the DOM find elsewhere in an open pane. */
export const canFind = () => inFileView() || inDomFindView();
const findActive = () => canFind() && diffNav.find.open;
const findStep = (dir: 1 | -1) => (inDomFindView() ? paneFindCtl.step : fileCtl()?.findStep)?.(dir);

/**
 * Scopes live right now, most specific first (see keymap.ts `Binding.scope`):
 * tree (diff file tree focused) > comment (a comment card has DOM focus) > select (line-select mode) > find (find bar open)
 * > diff (Diff tab) / files (PR Files tab) > pane > list.
 */
export function activeScopes(): Scope[] {
  const s: Scope[] = [];
  if (diffNav.treeFocus && inFileView()) s.push('tree');
  if (focusedCommentId()) s.push('comment');
  if (diffSel.select) s.push('select');
  if (ui.focus === 'pane' && findActive()) s.push('find');
  if (ui.focus === 'pane' && inPrFiles()) s.push('files');
  // `list` outranks `pr` so `right` in the list still focuses the pane (pr.openWork is for pane focus).
  if (ui.reposOpen) s.push('repos');
  if (ui.focus === 'list') s.push('list');
  if (ui.prRef && !ui.taskId) s.push('pr');
  if (ui.focus === 'pane' && (ui.taskId || ui.prRef || ui.rulesOpen || ui.reposOpen || ui.forgeOpen)) {
    if (ui.taskId && ui.tab === 'diff') s.push('diff');
    if (ui.taskId && ui.tab === 'terminal') s.push('terminal');
    if (ui.taskId && ui.tab === 'report') s.push('report');
    s.push('pane');
  }
  return s;
}

const focusedComment = () => findComment(focusedCommentId());

function stepComment(dir: 1 | -1) {
  const view = diffCtl.viewOf?.() ?? { snapshot: 'live', latest: true };
  const cards = stepTargets(ui.taskId ? commentsFor(ui.taskId) : [], view, ui.diffFiles, ui.showResolved);
  if (!cards.length) return toast(ui.showResolved ? 'No comments in this view' : 'No unresolved comments in this view');
  const cur = focusedCommentId();
  const i = cards.findIndex((c) => c.id === cur);
  const next = cards[i < 0 ? (dir === 1 ? 0 : cards.length - 1) : (i + dir + cards.length) % cards.length];
  jumpToComment(next); // unmarks its file as viewed, opens a resolved stub, scrolls and focuses
}

function move(delta: number) {
  if (ui.focus === 'pane' && inDiff() && diffCtl.move) {
    diffCtl.move(delta);
    return;
  }
  if (ui.focus === 'pane') {
    document.querySelector<HTMLElement>('[data-scroll]')?.scrollBy({ top: delta * 90, behavior: 'smooth' });
    return;
  }
  moveCursor(delta); // ListPanel scrolls the cursor row into view when the cursor key changes
}
function jump(end: boolean) {
  if (ui.focus === 'pane' && inDiff() && diffCtl.edge) {
    diffCtl.edge(end);
    return;
  }
  if (ui.focus === 'pane') {
    const go = () => {
      const el = document.querySelector<HTMLElement>('[data-scroll]');
      el?.scrollTo({ top: end ? el.scrollHeight : 0 });
    };
    // The start of a long transcript may not be drawn yet.
    if (!end && transcriptCtl.showAll) void transcriptCtl.showAll().then(go);
    else go();
    return;
  }
  setCursor(end ? items().length - 1 : 0);
}

/** PageUp / PageDown: a page of list rows or tree files, else a screenful of the pane's scroller. */
export function pageBy(dir: 1 | -1) {
  if (ui.focus === 'pane' && diffNav.treeFocus && inFileView()) {
    fileCtl()?.treeMove?.(dir * pageRows(document.querySelector('.tree'), '.tf'));
    return;
  }
  if (ui.focus === 'pane' && inFileView() && fileCtl()?.page) {
    fileCtl()?.page?.(dir);
    return;
  }
  if (ui.focus === 'pane') {
    const el = document.querySelector<HTMLElement>('[data-scroll]');
    el?.scrollBy({ top: dir * el.clientHeight * 0.9, behavior: 'smooth' });
    return;
  }
  moveCursor(dir * pageRows(document.querySelector('[data-list-scroll]'), '[data-key]'));
}

function turnStep(dir: 1 | -1) {
  const t = currentTask();
  if (!t || t.turn_count === 0) return toast('No turns yet');
  setTab('diff');
  if (ui.diff.mode !== 'turn') {
    ui.diff = { ...ui.diff, mode: 'turn', turn: dir === 1 ? 1 : t.turn_count };
    return;
  }
  ui.diff.turn = Math.max(1, Math.min(t.turn_count, ui.diff.turn + dir));
}

const diffMode = (mode: 'whole' | 'unviewed' | 'commits') => () => {
  setTab('diff');
  ui.diff.mode = mode;
};

const inReport = () => !!ui.taskId && ui.tab === 'report';
const reportAct = (what: Parameters<NonNullable<typeof reportCtl.act>>[0]) => () => reportCtl.act?.(what);
const REPORT_COMMANDS: Command[] = [
  { id: 'report.next', title: 'Report: next item', category: 'Report', hidden: true, when: inReport, run: () => reportCtl.move?.(1) },
  { id: 'report.prev', title: 'Report: previous item', category: 'Report', hidden: true, when: inReport, run: () => reportCtl.move?.(-1) },
  { id: 'report.toggle', title: 'Report: open / close the item', category: 'Report', when: inReport, run: () => reportCtl.toggle?.() },
  { id: 'report.accept', title: 'Report: accept', category: 'Report', when: inReport, run: reportAct('accept') },
  { id: 'report.fix', title: 'Report: ask for a fix', category: 'Report', when: inReport, run: reportAct('fix') },
  { id: 'report.decline', title: 'Report: leave it / dismiss', category: 'Report', when: inReport, run: reportAct('decline') },
  { id: 'report.comment', title: 'Report: comment on the item', category: 'Report', when: inReport, run: reportAct('comment') },
  { id: 'report.change', title: 'Report: ask for a change / add a note', category: 'Report', when: inReport, run: reportAct('change') },
  { id: 'report.task', title: 'Report: start a task from the follow-up', category: 'Report', when: inReport, run: reportAct('task') },
  { id: 'report.open', title: 'Report: open the subtask or first ref', category: 'Report', when: inReport, run: reportAct('open') },
  { id: 'report.undo', title: 'Report: clear the pending response', category: 'Report', when: inReport, run: reportAct('undo') },
  // ctrl-enter on the Report tab: the pending responses, else the pending comments (the tray's ⌃⏎ is shadowed here).
  { id: 'report.send', title: 'Report: send responses', category: 'Report',
    when: () => inReport() && !!ui.taskId && (pendingCount(reportFor(ui.taskId)) > 0 || pendingComments(ui.taskId).length > 0),
    run: () => {
      if (!ui.taskId) return;
      if (pendingCount(reportFor(ui.taskId)) > 0) void sendReport(ui.taskId);
      else void sendPending();
    } },
];

export const COMMANDS: Command[] = [
  { id: 'palette.open', title: 'Command palette', label: 'Palette', category: 'Global', hidden: true, run: () => openPalette('all') },
  { id: 'palette.commands', title: 'Run command…', category: 'Global', hidden: true, run: () => openPalette('commands') },
  { id: 'palette.tasks', title: 'Find task…', label: 'Find task', category: 'Global', run: () => openPalette('tasks') },
  { id: 'palette.archived', title: 'Unarchive a task…', label: 'Unarchive…', category: 'Task', run: () => openPalette('archived') },
  { id: 'palette.repos', title: 'New task in repo…', category: 'Global', run: () => openPalette('repos') },
  { id: 'palette.prs', title: 'Find PR…', label: 'Find PR', category: 'Global', run: () => openPalette('prs') },
  { id: 'palette.people', title: 'Find person…', category: 'Global', run: () => openPalette('people') },
  { id: 'cmdline.open', title: 'Command line', category: 'Global', hidden: true, run: () => openPalette('commands') },
  { id: 'palette.files', title: 'Find file in diff…', label: 'Find file', category: 'Global', when: inFileView, run: () => openPalette('files') },
  { id: 'codex.login', title: 'Sign in to Codex (ChatGPT) on the host…', label: 'Codex sign-in', category: 'Global', when: () => store.codexAuth?.available === true, run: openCodexLogin },
  { id: 'bazel.install', title: 'Bazel pool: install executor on the host', label: 'Install Bazel pool', category: 'Global', when: () => ui.whoami.scope !== 'mobile' && store.bazelPool?.mode === 'local' && (store.bazelPool.state === 'not_installed' || store.bazelPool.state === 'failed'), run: () => void installBazelPool() },
  { id: 'claude.login', title: 'Sign in to Claude on the host…', label: 'Claude sign-in', category: 'Global', run: openClaudeLogin },
  { id: 'keys.unlock', title: 'Unlock ssh key…', label: 'Unlock key', category: 'Global', when: () => ui.whoami.scope !== 'mobile' && lockedKeys(store.keys).length > 0, run: () => openKeyUnlock() },
  { id: 'help.toggle', title: 'Show keybindings', category: 'Global', when: () => !touchOnly(), run: () => { ui.help = !ui.help; } },
  { id: 'list.filter', title: 'Filter list', category: 'List', run: () => { ui.focus = 'list'; ui.mobilePane = false; document.querySelector<HTMLInputElement>('[data-filter]')?.focus(); } },

  ...(['inbox', 'prs', 'tasks', 'ignoring'] as ListMode[]).map(
    (m): Command => ({
      id: m === 'tasks' ? 'view.tasks' : `view.${m}`,
      title: {
        inbox: 'Go to Inbox', prs: 'Go to PRs', tasks: 'Go to Tasks',
        ignoring: 'Go to unopened review requests',
      }[m],
      label: { inbox: 'Inbox', prs: 'PRs list', tasks: 'Tasks list', ignoring: 'Unopened reviews' }[m],
      category: 'View',
      run: () => {
        if (ui.listHidden) setListHidden(false);
        setListMode(m);
        ui.focus = 'list';
        ui.mobilePane = false;
        if (m === 'inbox' && !paneOpen()) navigate({ kind: 'inbox' }, { focusPane: false });
      },
    }),
  ),
  { id: 'view.showSnoozed', title: 'View: show snoozed and muted', category: 'View', run: () => { setShowSnoozed(!ui.showSnoozed); toast(ui.showSnoozed ? 'Showing snoozed and muted' : 'Hiding snoozed and muted'); } },
  { id: 'prs.table', title: 'View: PR table', category: 'View', run: () => { setPrTable(!ui.prTable); toast(ui.prTable ? 'PR table on' : 'PR table off'); } },
  { id: 'inbox.toggle_group', title: 'View: collapse / expand team section', category: 'View', when: () => ui.listMode === 'inbox', run: () => toggleCursorSection() },
  { id: 'task.toggleSubtasks', title: 'View: fold / unfold subtasks', label: 'Fold subtasks', category: 'View', when: () => ui.listMode === 'tasks' && !ui.filter.trim() && !!cursorItem()?.kids, run: () => { const t = cursorItem()?.taskId; if (t) toggleSubtasks(t); } },
  { id: 'prs.toggleSection', title: 'View: collapse / expand section', category: 'View', run: () => { if (ui.listMode === 'prs' || ui.listMode === 'tasks') toggleCursorSection(); } },
  { id: 'view.groupByRepo', title: 'View: group by repo', category: 'View', when: () => ui.listMode === 'tasks' || ui.listMode === 'prs', run: toggleGroupByRepo },
  ...(['show', 'hide', 'only'] as const).map((m): Command => ({
    id: `view.drafts.${m}`, title: `View: drafts ${m}`, category: 'View', when: () => ui.listMode === 'inbox' || ui.listMode === 'prs',
    run: () => { ui.filter = setTerm(ui.filter, 'is', 'draft', m === 'only' ? 'pos' : m === 'hide' ? 'neg' : null); toast(`Drafts: ${m}`); },
  })),
  { id: 'view.sort', title: 'View: sort PRs (cycle order)', category: 'View', run: cyclePrSort },


  { id: 'nav.down', title: 'Move down', category: 'Navigate', hidden: true, run: () => move(1) },
  { id: 'nav.up', title: 'Move up', category: 'Navigate', hidden: true, run: () => move(-1) },
  { id: 'focus.list', title: 'Focus the list', category: 'Navigate', hidden: true, when: () => ui.focus === 'pane', run: () => { if (ui.listHidden) setListHidden(false); ui.focus = 'list'; ui.mobilePane = false; } },
  { id: 'view.toggleList', title: 'View: hide / show the list', category: 'View', run: () => setListHidden(!ui.listHidden) },
  { id: 'focus.pane', title: 'Focus the open pane', category: 'Navigate', hidden: true, when: () => ui.focus === 'list' && paneOpen(), run: () => { ui.focus = 'pane'; ui.mobilePane = true; } },
  { id: 'nav.pageDown', title: 'Page down', category: 'Navigate', hidden: true, run: () => pageBy(1) },
  { id: 'nav.pageUp', title: 'Page up', category: 'Navigate', hidden: true, run: () => pageBy(-1) },
  { id: 'nav.top', title: 'Go to top', category: 'Navigate', run: () => jump(false) },
  { id: 'nav.bottom', title: 'Go to bottom', category: 'Navigate', run: () => jump(true) },
  {
    id: 'task.open', title: 'Open task / PR', category: 'Navigate', hidden: true,
    when: () => ui.focus === 'list' && !!(cursorItem()?.taskId || cursorItem()?.pr),
    run: () => { const it = cursorItem(); const r = it && openTarget(it); if (r) navigate(r); },
  },
  { id: 'task.new', title: 'New task…', category: 'Task', run: () => startNewTask() },
  { id: 'pane.back', title: 'Back to list', category: 'Navigate', hidden: true,
    // Esc: pane -> list focus (pane stays open on desktop); Esc again in the list closes the pane.
    when: () => ui.focus === 'pane' || ui.mobilePane || paneOpen(),
    run: () => {
      const narrow = typeof window !== 'undefined' && window.matchMedia?.('(max-width: 800px)').matches;
      if (ui.focus === 'pane' && !narrow) { ui.focus = 'list'; return; }
      closePane();
    } },

  { id: 'tab.transcript', title: 'Tab: Transcript', category: 'Task', when: hasTask, run: () => setTab('transcript') },
  { id: 'tab.diff', title: 'Tab: Diff', category: 'Task', when: hasTask, run: () => setTab('diff') },
  { id: 'tab.terminal', title: 'Tab: Terminal', category: 'Task', when: () => hasTask() && terminalAllowed(), run: () => setTab('terminal') },
  { id: 'terminal.focus', title: 'Type in the terminal', category: 'Task', when: () => hasTask() && ui.tab === 'terminal' && !!terminalCtl.focus, run: () => terminalCtl.focus?.() },
  { id: 'tab.report', title: 'Tab: Report', category: 'Task', when: hasTask, run: () => setTab('report') },
  ...REPORT_COMMANDS,
  { id: 'task.tab.pr', title: 'Tab: Pull request', category: 'Task', when: () => hasTask() && !!prForTask(ui.taskId ?? ''), run: () => setTab('pr') },

  {
    id: 'composer.focus', title: 'Write a message to the agent', category: 'Task', when: () => hasTask() && !currentTask()?.done_at,
    run: () => { setTab('transcript'); ui.focus = 'pane'; ui.mobilePane = true; ui.composerTick++; },
  },
  { id: 'permission.allow', title: 'Approve permission', category: 'Task', when: () => !!focusedPermissionId(), run: () => void decide(focusedPermissionId()!, 'allow') },
  { id: 'permission.deny', title: 'Deny permission', category: 'Task', when: () => !!focusedPermissionId(), run: () => void decide(focusedPermissionId()!, 'deny') },
  {
    id: 'task.interrupt', title: 'Interrupt the agent', category: 'Task',
    when: () => hasTask() && !currentTask()?.done_at && !window.getSelection()?.toString(),
    run: () => void interrupt(ui.taskId!),
  },
  {
    // Not bound in the keymap: App.svelte fires it when Esc is pressed twice within 500ms outside text
    // fields (the first Esc still acts at once, e.g. pane.back), and only if the open task is running.
    id: 'task.interrupt.esc', title: 'Interrupt the agent', category: 'Task', hidden: true,
    when: () => hasTask() && !currentTask()?.done_at && currentTask()?.agent_state === 'running',
    run: () => void interrupt(ui.taskId!),
  },
  {
    // The latest running subagent's conversation (else the latest); from one, back to the task.
    id: 'task.subagents', title: 'Open a subagent / back to the task', label: 'Subagents', category: 'Task',
    when: () => hasTask() && cap('sub_work') && (!!ui.agent || !!currentTask()?.activity?.subagents.length || (store.transcripts[ui.taskId!] ?? []).some((e) => e.type === 'tool_use' && subKindOf(e.name, e.input) === 'subagent')),
    run: () => (ui.agent ? closeAgent() : openAgent(ui.taskId!)),
  },
  {
    id: 'task.subagent_tree', title: "Show / hide this task's subagents in the list", label: 'Subagent tree', category: 'Task',
    when: () => { const t = currentTask(); return !!t && cap('sub_work') && listedSubagents(t).length > 0; },
    run: () => { const t = currentTask(); if (t) { toggleSubTree(t); toast(subTreeOpen(t) ? 'Subagents shown in the list' : 'Subagents hidden in the list'); } },
  },
  {
    // Ctrl+B in claude. Not bound in the keymap (ctrl-b toggles the list): App.svelte fires it when ctrl-b is
    // pressed twice within 500ms, so the pair leaves the list as it was.
    id: 'task.background', title: 'Move running commands to the background', label: 'Background', category: 'Task',
    when: () => { const t = currentTask(); return !!t && cap('background') && !t.done_at && t.agent_state === 'running' && foregroundCalls(store.transcripts[t.id] ?? [], t.activity).length > 0; },
    run: () => void backgroundTask(ui.taskId!),
  },
  {
    id: 'task.stop_background', title: 'Stop background jobs', category: 'Task',
    when: () => hasTask() && cap('stop_task') && !currentTask()?.done_at && runningBackgroundWork(currentTask()?.activity).length > 0,
    run: () => void stopBackground(ui.taskId!),
  },
  {
    // `!` shell commands (same ids in the TUI).
    id: 'shell.send_last', title: 'Send the last shell output to the agent', label: 'Send shell output', category: 'Task',
    when: () => hasTask() && !currentTask()?.done_at && !!lastFinishedRun(store.transcripts[ui.taskId!]),
    run: () => sendShellToComposer(ui.taskId!, lastFinishedRun(store.transcripts[ui.taskId!])!),
  },
  {
    id: 'shell.stop', title: 'Stop running shell commands', label: 'Stop shell', category: 'Task',
    when: () => hasTask() && runningRuns(store.transcripts[ui.taskId!]).length > 0,
    run: () => { for (const r of runningRuns(store.transcripts[ui.taskId!])) void killShell(ui.taskId!, r.run_id); },
  },
  {
    id: 'message.steer_queued', title: 'Steer all queued messages now', category: 'Task',
    when: () => hasTask() && !currentTask()?.done_at && currentTask()?.agent_state === 'running' && queuedOf(store.transcripts[ui.taskId!]).length > 0,
    run: () => void steerAllQueued(ui.taskId!),
  },
  { id: 'task.rename', title: 'Rename task', label: 'Rename', category: 'Task', when: () => !!targetTask(), run: startRename },
  { id: 'task.set_mode', title: 'Task: set permission mode…', label: 'Mode', category: 'Task', when: canSet, run: () => openSettingsPicker('permission_mode') },
  { id: 'task.set_model', title: 'Task: set model…', label: 'Model', category: 'Task', when: canSet, run: () => openSettingsPicker('model') },
  { id: 'task.set_effort', title: 'Task: set effort…', label: 'Effort', category: 'Task', when: () => canSet() && capsOf(ui.taskId ? store.tasks[ui.taskId] : undefined, ui.options).efforts.length > 0, run: () => openSettingsPicker('effort') },
  // Rewind / fork pick a message of the open task in the palette (the transcript's ⋯ menus offer the same per message).
  { id: 'task.rewind', title: 'Rewind to before a message…', label: 'Rewind', category: 'Task', when: canRewind, run: () => openPalette('rewind') },
  { id: 'task.fork', title: 'Fork task from a message…', label: 'Fork', category: 'Task', when: () => hasTask() && cap('fork'), run: () => openPalette('fork') },
  { id: 'task.parent', title: 'Group under task…', label: 'Group under…', category: 'Task', when: hasTask, run: () => openPalette('parent') },
  { id: 'task.archive', title: 'Archive task', label: 'Archive', category: 'Task', when: () => { const t = targetTask(); return !!t && !t.archived_at; }, run: () => void archiveTask(targetTask()!.id) },
  // Bound to `space A`: archives, or unarchives an archived task (the two plain commands are for the palette).
  { id: 'task.archiveToggle', title: 'Archive / unarchive task', label: 'Archive / unarchive', category: 'Task', hidden: true, when: () => !!targetTask(), run: () => { const t = targetTask(); if (t) void (t.archived_at ? unarchiveTask(t.id) : archiveTask(t.id)); } },
  { id: 'task.unarchive', title: 'Unarchive task', label: 'Unarchive', category: 'Task', when: () => !!targetTask()?.archived_at, run: () => void unarchiveTask(targetTask()!.id) },
  { id: 'task.delete', title: 'Delete task permanently…', category: 'Task', when: () => { const t = targetTask(); return !!t && !!t.done_at; }, run: () => void requestDelete(targetTask()!.id) },
  { id: 'view.subagentsAuto', title: 'View: expand running subagents in the task list (on / off)', category: 'View', run: () => setSubTreeAuto(!subTree.auto) },
  { id: 'view.subagentsDone', title: 'View: show finished subagents in the task list (on / off)', category: 'View', run: () => setSubTreeDone(!subTree.done) },
  { id: 'view.showArchived', title: 'View: show archived tasks', category: 'View', run: () => { toggleShowArchived(); toast(ui.showArchived ? 'Showing archived tasks' : 'Hiding archived tasks'); } },
  { id: 'theme.dark', title: 'View: theme dark', category: 'View', run: () => setTheme('dark') },
  { id: 'theme.light', title: 'View: theme light', category: 'View', run: () => setTheme('light') },
  { id: 'theme.system', title: 'View: theme follow system', category: 'View', run: () => setTheme('system') },
  { id: 'theme.toggle', title: 'View: toggle light / dark', category: 'View', run: toggleTheme },
  { id: 'notify.desktop', title: 'View: desktop notifications', category: 'View', run: () => void toggleDesktopNotify() },
  { id: 'notify.test', title: 'Send a test desktop notification', category: 'View', run: testDesktopNotify },
  { id: 'task.snooze', title: 'Snooze…', label: 'Snooze', category: 'Inbox', when: () => !!snoozeTarget(), run: openSnoozePicker },
  { id: 'author.watch', title: 'Watch / unwatch PR author', category: 'Inbox', when: () => !!focusedAuthor(), run: () => void toggleTag(focusedAuthor()!, 'watch') },
  { id: 'author.mute', title: 'Mute / unmute PR author', category: 'Inbox', when: () => !!focusedAuthor(), run: () => void toggleTag(focusedAuthor()!, 'mute') },
  { id: 'author.priority', title: 'Toggle priority for PR author', category: 'Inbox', when: () => !!focusedAuthor(), run: () => void toggleTag(focusedAuthor()!, 'priority') },
  // ---- M4: rules ----
  { id: 'view.forge', title: 'Go to Forge', label: 'Forge', category: 'Forge', run: openForge },
  { id: 'view.repos', title: 'Go to Repos', label: 'Repos', category: 'Repos', run: openRepos },
  { id: 'rules.open', title: 'Go to Rules', label: 'Rules', category: 'Rules', run: openRules },
  { id: 'settings.prCommands', title: 'Settings: PR commands (what orochi types into PR sessions)', category: 'Rules', run: openRules },
  { id: 'rules.reload', title: 'Rules: reload rules.toml', category: 'Rules', run: () => void reloadRules() },
  { id: 'config.reload', title: 'Reload config', category: 'Config', run: () => void reloadConfig() },
  { id: 'forge.poll', title: 'Refresh PRs: poll forges now', category: 'Forge', run: () => void pollNow() },
  { id: 'pr.workOn', title: 'PR: work on this PR (open its session, or start one with no first message)', label: 'Work on PR', category: 'PR', when: () => !!currentPr(), run: () => void workOnPr(currentPr()!) },
  { id: 'pr.review', title: 'PR: review (open or start session)', label: 'Review PR', category: 'PR', when: () => !!currentPr(), run: () => void openOrStartPrTask(currentPr()!, 'review') },
  { id: 'pr.review.new', title: 'PR: start another review task', category: 'PR', when: () => !!currentPr(), run: () => void startPrTask(currentPr()!, 'review') },
  { id: 'pr.address', title: 'PR: address feedback', label: 'Address PR', category: 'PR', when: () => canAddressPr(currentPr(), store.tasks), run: () => void openOrStartPrTask(currentPr()!, 'work') },
  { id: 'pr.work', title: 'PR: start work task', category: 'PR', when: () => !!currentPr(), run: () => void startPrTask(currentPr()!, 'work') },
  { id: 'pr.seen', title: 'PR: mark seen', category: 'PR', when: () => !!currentPr(), run: () => void setPrSeen(currentPr()!, true) },
  { id: 'pr.unseen', title: 'PR: mark unread', category: 'PR', when: () => !!currentPr(), run: () => void setPrSeen(currentPr()!, false) },
  { id: 'pr.toggleSeen', title: 'PR: toggle seen / unread', category: 'PR', hidden: true, when: () => !!currentPr(), run: () => { const p = currentPr()!; void setPrSeen(p, p.unseen); } },
  { id: 'pr.decline_review', title: 'PR: decline review', category: 'PR', when: () => reviewRequestActions(currentPr()).decline, run: () => requestDeclineReview(currentPr()!) },
  { id: 'pr.remove_team_request', title: 'PR: remove team review request', category: 'PR', when: () => reviewRequestActions(currentPr()).teams.length > 0, run: () => requestRemoveTeamRequest(currentPr()!) },
  {
    id: 'pr.openWork', title: "PR: open its work session", category: 'PR',
    when: () => !!ui.prRef && !ui.taskId && ui.focus === 'pane' && !!openPrWork(),
    run: () => { const t = openPrWork(); if (t) openTask(t.id); },
  },
  { id: 'pr.watch', title: 'PR: watch for 30 days (keep it although no search lists it)', category: 'PR', when: () => currentPr()?.state === 'open' && !isWatched(currentPr()), run: () => void setPrWatch(currentPr()!, true) },
  { id: 'pr.unwatch', title: 'PR: stop watching', category: 'PR', when: () => isWatched(currentPr()), run: () => void setPrWatch(currentPr()!, false) },
  { id: 'pr.watchLink', title: 'PR: watch a PR by link…', category: 'PR', run: () => openPalette('prs') },
  { id: 'pr.refresh', title: 'PR: refresh this PR from the forge', category: 'PR', when: () => !!currentPr(), run: () => void refreshPr(currentPr()!) },
  { id: 'pr.tab.overview', title: 'PR: Overview tab', category: 'PR', when: () => inPrView(), run: () => { ui.prTab = 'overview'; } },
  { id: 'pr.file.next', title: 'PR: next file', category: 'PR', hidden: true, when: inPrFiles, run: () => prFilesCtl.nextFile?.() },
  { id: 'pr.file.prev', title: 'PR: previous file', category: 'PR', hidden: true, when: inPrFiles, run: () => prFilesCtl.prevFile?.() },
  { id: 'pr.tab.files', title: 'PR: Files changed tab', category: 'PR', when: () => inPrView(), run: () => { ui.prTab = 'files'; } },
  { id: 'snooze.hour', title: 'Snooze for 1 hour', category: 'Inbox', when: () => !!snoozeTarget(), run: () => void snoozeNow('hour') },
  { id: 'snooze.tonight', title: 'Snooze until tonight', category: 'Inbox', when: () => !!snoozeTarget(), run: () => void snoozeNow('tonight') },
  { id: 'snooze.tomorrow', title: 'Snooze until tomorrow 9:00', category: 'Inbox', when: () => !!snoozeTarget(), run: () => void snoozeNow('tomorrow') },
  { id: 'snooze.week', title: 'Snooze until next Monday', category: 'Inbox', when: () => !!snoozeTarget(), run: () => void snoozeNow('week') },
  { id: 'snooze.activity', title: 'Snooze until new activity', category: 'Inbox', when: () => !!snoozeTarget(), run: () => void snoozeNow('activity') },
  { id: 'snooze.clear', title: 'Wake: clear snooze', category: 'Inbox', when: () => !!snoozeTarget(), run: () => { const t = snoozeTarget(); if (t) void snoozeClear(t); } },
  { id: 'pr.forge', title: 'PR: open on forge', label: 'Open on forge', category: 'PR', when: () => !!forgePr(), run: () => { window.open(forgePr()!.html_url, '_blank', 'noopener'); } },
  { id: 'repo.discover', title: 'Discover repos', category: 'Repos', run: () => void discoverRepos() },
  { id: 'repo.add', title: 'Add repo…', category: 'Repos', run: addRepoHere },
  { id: 'repo.pruneWorktrees', title: 'Free disk space: remove unused worktrees…', label: 'Free disk space', category: 'Repos', run: () => void requestPruneWorktrees() },
  { id: 'repos.add', title: 'Add repo', label: 'Add repo', category: 'Repos', hidden: true, when: () => ui.reposOpen, run: addRepoHere },
  { id: 'repos.discover', title: 'Discover repos', label: 'Discover repos', category: 'Repos', hidden: true, when: () => ui.reposOpen, run: () => void discoverRepos() },

  { id: 'diff.prevTurn', title: 'Diff: previous turn', category: 'Diff', when: hasTask, run: () => turnStep(-1) },
  { id: 'diff.nextTurn', title: 'Diff: next turn', category: 'Diff', when: hasTask, run: () => turnStep(1) },
  { id: 'diff.prevFile', title: 'Diff: previous file', category: 'Diff', when: inFileView, run: () => fileCtl()?.prevFile?.() },
  { id: 'diff.nextFile', title: 'Diff: next file', category: 'Diff', when: inFileView, run: () => fileCtl()?.nextFile?.() },
  { id: 'diff.toggleFile', title: 'Diff: collapse / expand current file', category: 'Diff', when: inFileView, run: () => fileCtl()?.toggleFile?.() },
  { id: 'diff.pageDown', title: 'Diff: half page down', category: 'Diff', hidden: true, when: inFileView, run: () => fileCtl()?.page?.(1) },
  { id: 'diff.pageUp', title: 'Diff: half page up', category: 'Diff', hidden: true, when: inFileView, run: () => fileCtl()?.page?.(-1) },
  { id: 'diff.tree', title: 'Diff: toggle file tree', label: 'File tree', category: 'Diff', when: inFileView, run: () => fileCtl()?.toggleTree?.() },
  { id: 'diff.tree.focus', title: 'Go to file tree', label: 'File tree focus', category: 'Diff', when: inFileView, run: () => fileCtl()?.focusTree?.() },
  { id: 'tree.next', title: 'File tree: next file', category: 'Diff', hidden: true, when: () => diffNav.treeFocus, run: () => fileCtl()?.treeMove?.(1) },
  { id: 'tree.prev', title: 'File tree: previous file', category: 'Diff', hidden: true, when: () => diffNav.treeFocus, run: () => fileCtl()?.treeMove?.(-1) },
  { id: 'tree.pageDown', title: 'File tree: page down', category: 'Diff', hidden: true, when: () => diffNav.treeFocus, run: () => pageBy(1) },
  { id: 'tree.pageUp', title: 'File tree: page up', category: 'Diff', hidden: true, when: () => diffNav.treeFocus, run: () => pageBy(-1) },
  { id: 'tree.top', title: 'File tree: first file', category: 'Diff', hidden: true, when: () => diffNav.treeFocus, run: () => fileCtl()?.treeMove?.(-1e9) },
  { id: 'tree.bottom', title: 'File tree: last file', category: 'Diff', hidden: true, when: () => diffNav.treeFocus, run: () => fileCtl()?.treeMove?.(1e9) },
  { id: 'tree.open', title: 'File tree: jump to file', category: 'Diff', hidden: true, when: () => diffNav.treeFocus, run: () => fileCtl()?.treeOpen?.() },
  { id: 'tree.cancel', title: 'File tree: back to the diff', category: 'Diff', hidden: true, when: () => diffNav.treeFocus, run: () => { diffNav.treeFocus = false; } },
  { id: 'find.open', title: 'Find in page', category: 'Diff', when: canFind, run: () => openFind() },
  { id: 'find.next', title: 'Find: next match', category: 'Diff', hidden: true, when: findActive, run: () => findStep(1) },
  { id: 'find.prev', title: 'Find: previous match', category: 'Diff', hidden: true, when: findActive, run: () => findStep(-1) },
  { id: 'find.focus', title: 'Find: edit the query', category: 'Diff', hidden: true, when: findActive, run: () => openFind() },
  { id: 'find.close', title: 'Find: close and clear highlights', category: 'Diff', hidden: true, when: findActive, run: closeFind },
  { id: 'diff.prevHunk', title: 'Diff: previous hunk', category: 'Diff', when: inDiff, run: () => diffCtl.prevHunk?.() },
  { id: 'diff.nextHunk', title: 'Diff: next hunk', category: 'Diff', when: inDiff, run: () => diffCtl.nextHunk?.() },
  { id: 'diff.whole', title: 'Diff: whole change', category: 'Diff', when: hasTask, run: diffMode('whole') },
  { id: 'diff.unviewed', title: 'Diff: unviewed changes', category: 'Diff', when: hasTask, run: diffMode('unviewed') },
  { id: 'diff.commits', title: 'Diff: commits and uncommitted changes', category: 'Diff', when: hasTask, run: diffMode('commits') },
  { id: 'diff.freeze', title: 'Diff: freeze / unfreeze live updates', category: 'Diff', when: () => inDiff() && isLive(ui.diff) && !!diffCtl.freeze, run: () => diffCtl.freeze?.() },
  { id: 'diff.sinceFrozen', title: 'Diff: unfreeze to the changes since the frozen turn', category: 'Diff', when: () => inDiff() && !!diffCtl.sinceFrozen && frozenTurnOf() !== null, run: () => diffCtl.sinceFrozen?.() },
  { id: 'diff.layout', title: 'Diff: toggle side-by-side / unified', category: 'Diff', run: toggleLayout },
  { id: 'diff.markSeen', title: 'Diff: mark as seen', category: 'Diff', when: hasTask, run: () => void api.markSeen(ui.taskId!).then(() => toast('Marked as seen')) },

  // ---- M2: line comments (scopes in keymap.ts; `when` only checks state so the palette can run them) ----
  { id: 'diff.select', title: 'Diff: select lines', category: 'Comments', when: () => inDiff() && !!diffCtl.select, run: () => diffCtl.select?.() },
  { id: 'diff.comment', title: 'Diff: comment on selection / line', category: 'Comments', when: () => inDiff() && !!diffCtl.comment, run: () => diffCtl.comment?.() },
  { id: 'diff.cancel', title: 'Diff: cancel line selection', category: 'Comments', hidden: true, when: () => !!diffSel.select, run: () => { diffSel.select = null; cancelEditor(); } },
  { id: 'comment.prev', title: 'Comment: previous', category: 'Comments', when: inDiff, run: () => stepComment(-1) },
  { id: 'comment.next', title: 'Comment: next', category: 'Comments', when: inDiff, run: () => stepComment(1) },
  { id: 'comment.send', title: 'Comment: send now', category: 'Comments', when: () => focusedComment()?.status === 'pending', run: () => void sendComments(ui.taskId!, [focusedCommentId()!]) },
  { id: 'comment.edit', title: 'Comment: edit', category: 'Comments', when: () => focusedComment()?.status === 'pending', run: () => editComment(focusedComment()!) },
  { id: 'comment.delete', title: 'Comment: delete', label: 'Delete', category: 'Comments', when: () => focusedComment()?.status === 'pending', run: () => void deleteComment(focusedComment()!) },
  { id: 'comment.resolve', title: 'Comment: resolve / reopen', category: 'Comments', when: () => !!focusedComment(), run: () => { const c = focusedComment()!; if (c.status === 'resolved') void setCommentStatus(c, 'sent'); else void setCommentStatus(c, 'resolved'); } },
  { id: 'comment.reply', title: 'Comment: reply', category: 'Comments', when: () => !!focusedComment(), run: () => replyToComment(focusedComment()!) },
  { id: 'comments.send', title: 'Comments: send batch', category: 'Comments', when: () => !!ui.taskId && pendingComments(ui.taskId).length > 0, run: () => void sendPending() },
  { id: 'comments.tray', title: 'Comments: toggle batch tray', label: 'Comment tray', category: 'Comments', when: hasTask, run: () => (ui.tray.open = !ui.tray.open) },
  { id: 'comments.resolved', title: 'Comments: show / hide resolved', category: 'Comments', run: () => { toggleShowResolved(); toast(ui.showResolved ? 'Showing resolved comments' : 'Hiding resolved comments'); } },
  { id: 'comments.note', title: 'Comments: write overall note', label: 'Note', category: 'Comments', when: () => !!ui.taskId && pendingComments(ui.taskId).length > 0, run: () => { ui.tray.open = true; queueMicrotask(() => document.querySelector<HTMLTextAreaElement>('[data-tray-note]')?.focus()); } },
  // Host profiles (native app only; none in a plain browser). The bridge is read once at load.
  ...profileCommands(),
];

// A mobile client may not decide permissions or run shell commands: hide those commands and their keys.
for (const c of COMMANDS) {
  if (commandAllowedFor('mobile', c.id)) continue;
  const w = c.when;
  c.when = () => commandAllowedFor(ui.whoami.scope, c.id) && (w ? w() : true);
}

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
  if (touchOnly()) return [];
  return bindings.filter((b) => b.command === id).map((b) => b.keys);
}

/**
 * Display form of a command's primary key binding for button hints ("" when it is palette-only). Prefers an
 * unscoped binding, then the first one; always derived from the live table so hints cannot go stale.
 */
export function keyHint(id: string): string {
  if (touchOnly()) return '';
  const bs = bindings.filter((b) => b.command === id);
  const b = bs.find((x) => !x.scope) ?? bs[0];
  return b ? formatKeys(b.keys) : '';
}
