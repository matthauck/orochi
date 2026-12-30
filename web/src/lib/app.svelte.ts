// Application state (Svelte runes) + actions. Commands (commands.ts) call into this module.

import { FULL_WHOAMI, type Whoami } from './scope';
import { trimWithSpans, type TextSpan } from './pastes';
import { isQuestionTool } from './questions';
import { activePrTask, anyActivePrTask, withTask } from './prtasks';
import { createInflight } from './inflight';
import { checkWebBuild } from './webbuild';
import { cleanTitle } from './rename';
import { ApiError, authHooks, createHttpApi, initFromUrl, isMock, redeemLoginCode, setToken, type Api, type BranchChoice } from './api';
import type { DiffPin, DiffView, LineAnchor } from './diffmodel';
import { composeMessage, displayRange, toggleReaction, type ViewSnapshot } from './comments';
import { wantsArchived, applyCollapsed, collapseSubtasks, buildSections, TASK_SORTS, TASK_SORT_LABEL, type TaskSort, flatItems, INBOX_COLLAPSIBLE, parseCollapsed, sectionOfKey, toggleCollapsed, UNCOLLAPSIBLE, PR_SORTS, PR_SORT_LABEL, type ListItem, type ListMode, type PrCol, type PrColSort, type PrSort, type Section } from './lists';
import { withMockLatency } from './mocklatency';
import { fetchAllEntries } from './paginate';
import { transcriptCtl } from './transcriptwindow';
import { createSwr, debounceByKey, Lru } from './swr';
import { notDoneReason } from './archive';
import { lastNotifyText, notifyTag, readEnabled, safeRoute, skipReason, support, writeEnabled, type LastNotify, type Permission, type Support } from './desktopNotify';
import { applyEvent, dropTaskData, emptyState, prKey, upsertEntry, upsertReplyEntry, addEntryIfAbsent, mergeFetched, type State } from './reduce';
import { hashFor, indexForRoute, resolveCursor, routeEquals, stepCursor } from './nav';
import { parseHash, type Route } from './router';
import { snoozePresets } from './snooze';
import { reviewRequestActions } from './reviewrequest';
import { parentOf, runningBackgroundWork } from './subwork';
import { subagentUse } from './subagents';
import { queuedOf, refreshAfter } from './interrupt';
import { shellSendText, type ShellRunEntry } from './shell';
import { FALLBACK_OPTIONS, patchBody, type Options, type SettingField } from './taskSettings';
import type {
  AttachmentRef, Comment, CommentAnchor, ReportChoice, ReportItem, Completions, Decision, DiffResponse, IgnoringEntry, PersonTag, PrDiffResponse, PrRef, PrView, RemoveReviewRequestBody, Repo, RewindRestore, SnoozeBody, SubWork, TaskDeleteSummary, TaskView, TranscriptEntry, WorktreePrune,
} from './types';
import { formatBytes } from './attachments';

initFromUrl();
export const mock = isMock();
if (!mock) await redeemLoginCode();
// The mock API and its demo data load only in mock mode (`?mock=1`), so they stay out of the main bundle.
export const api: Api = mock ? withMockLatency((await import('./mock')).createMockApi()) : createHttpApi();

function lsGet(k: string): string | null {
  try { return localStorage.getItem(k); } catch { return null; }
}
function lsSet(k: string, v: string) {
  try { localStorage.setItem(k, v); } catch { /* ignore */ }
}
/** The Board and By-repo views are gone: a stored `tree` mode becomes the Tasks list grouped by repo. */
function storedListMode(): ListMode {
  const v = lsGet('orochi.listMode');
  if (v === 'tree') lsSet('orochi.groupRepo.tasks', '1');
  if (v === 'board' || v === 'tree') lsSet('orochi.listMode', 'tasks');
  return v === 'inbox' || v === 'prs' || v === 'tasks' || v === 'ignoring' ? v : v === 'board' || v === 'tree' ? 'tasks' : 'inbox';
}

import { asTab, type Tab } from './tabs';
import { repoLabel } from './repoclone';
import { lockedKeys } from './keyunlock';
export type { Tab };
/** Tabs inside the PR detail view. */
export type PrTab = 'overview' | 'files';
export type PaletteScope = 'all' | 'commands' | 'tasks' | 'repos' | 'files' | 'prs' | 'people' | 'archived' | 'rewind' | 'fork' | 'parent';

/** Server-derived state, updated by the event reducer. */
export const store: State = $state(emptyState());

export const ui = $state({
  conn: 'connecting' as 'connecting' | 'open' | 'closed',
  unauthorized: false,
  /** GET /api/whoami; `mobile` hides shell, terminal attach and permission decisions (questions stay answerable). */
  whoami: FULL_WHOAMI as Whoami,
  listMode: storedListMode(),
  /** Stable key of the list row the cursor is on (never an index: live inserts must not move it). */
  cursorKey: null as string | null,
  /** Last known index of that row; used when its row disappears. */
  cursorAt: 0,
  filter: '',
  /** First full refetch finished (distinguishes "loading" from "not found" in the pane). */
  loaded: false,
  /** Why the pane has nothing to show for the current route (replaces endless spinners and repeat toasts). */
  missing: null as null | { what: 'task' | 'pull request'; label: string; message: string },
  /** Per list: group its rows into collapsible per-repo sections (remembered per browser). */
  groupRepo: { tasks: lsGet('orochi.groupRepo.tasks') === '1', prs: lsGet('orochi.groupRepo.prs') === '1' } as Record<'tasks' | 'prs', boolean>,
  /** List archived tasks too (fetches `archived=all`). */
  showArchived: lsGet('orochi.showArchived') === '1',
  /** "Free disk space" confirm: the dry run of `POST /api/worktrees/prune`. */
  confirmPrune: null as null | { summary: WorktreePrune; busy: boolean },
  /** Delete confirm: the dry-run summary of what will be removed / kept. */
  confirmDelete: null as null | { summary: TaskDeleteSummary; busy: boolean },
  /** Confirm before dropping a review request on the forge: `team: null` = decline for me; `choices` = teams to pick from. */
  confirmReviewRemoval: null as null | { ref: PrRef; team: string | null; choices: string[]; busy: boolean },
  /** In-app confirm dialog (replaces window.confirm). */
  /** `terminal`: the ask is about commands running in the task's terminal (kill them?), not unsaved work. */
  confirm: null as null | { taskId: string; title: string; message: string; children?: boolean; branch?: BranchChoice; terminal?: boolean; followUps?: boolean; force?: boolean; killTerminal?: boolean; allowFollowUps?: boolean },
  /** Archiving a task whose branch is not merged: delete the branch or keep it? */
  branchPrompt: null as null | { taskId: string; title: string; message: string; children: boolean; force: boolean; killTerminal?: boolean; allowFollowUps?: boolean },
  /** Archiving a task with tasks grouped under it: archive them too, or only it? */
  archiveGroup: null as null | { taskId: string; title: string; count: number },
  taskId: null as string | null,
  /** M3: PR detail open in the pane (mutually exclusive with `taskId`). */
  prRef: null as PrRef | null,
  /** M4: the Rules view is open in the pane. */
  rulesOpen: false,
  /** The Repos page is open in the pane. */
  reposOpen: false,
  /** Set by `repo.add`; the Repos page opens and focuses its add-by-URL input, then clears it. */
  reposAdd: false,
  /** The Forge page is open in the pane. */
  forgeOpen: false,
  /** M3: show the "Snoozed" section in the inbox. */
  showSnoozed: lsGet('orochi.showSnoozed') === '1',
  /** M3: snooze picker modal. */
  /** The "sign in to Claude on the host" dialog (`ClaudeLogin.svelte`). */
  claudeLogin: false,
  /** The "sign in to Codex on the host" dialog (`CodexLogin.svelte`). */
  codexLogin: false,
  /** `key_file` the ssh key dialog is about (`KeyUnlock.svelte`). */
  keyUnlock: null as string | null,
  /** An attached image shown full size over the page (clicked in the transcript or the composer). */
  imageView: null as null | { src: string; alt: string; name?: string },
  snooze: { open: false, target: null as null | { kind: 'task'; id: string } | { kind: 'pr'; ref: PrRef } },
  ignoring: [] as IgnoringEntry[],
  /** PR rows order in the inbox and PRs views. */
  /** Tasks list order; `created` keeps rows in place while agents work. */
  taskSort: ((): TaskSort => { const v = lsGet('orochi.taskSort'); return TASK_SORTS.includes(v as TaskSort) ? (v as TaskSort) : 'created'; })(),
  prSort: ((): PrSort => { const v = lsGet('orochi.prSort'); return PR_SORTS.includes(v as PrSort) ? (v as PrSort) : 'default'; })(),
  /** PRs view: order by a table column (null = role sections + `prSort`). */
  prColSort: null as PrColSort | null,
  /** PRs view: ids of collapsed sections (remembered per browser). */
  /** Tasks whose subtasks are folded away in the Tasks list (per device). */
  collapsedTasks: ((): string[] => { try { const v = JSON.parse(lsGet('orochi.collapsedTasks') ?? '[]'); return Array.isArray(v) ? v.filter((x) => typeof x === 'string') : []; } catch { return []; } })(),
  collapsedSecs: ((): string[] => { try { const v = JSON.parse(lsGet('orochi.prCollapsed') ?? '[]'); return Array.isArray(v) ? v.filter((x) => typeof x === 'string') : []; } catch { return []; } })(),
  /** Inbox: ids of collapsed team sections (`teammates` / `others`), remembered per browser. */
  inboxCollapsed: parseCollapsed(lsGet('orochi.inboxCollapsed')),
  /** Show the wide PR table in the main pane when the PRs list is active and no PR is open. */
  prTable: lsGet('orochi.prTable') !== '0',
  /** Width in px of the list column on desktop layouts (null = default `--list-w`). */
  listHidden: lsGet('orochi.listHidden') === '1',
  listW: ((): number | null => { const v = Number(lsGet('orochi.listW')); return Number.isFinite(v) && v > 0 ? v : null; })(),
  /** Tab of the open PR detail. */
  prTab: 'overview' as PrTab,
  /** `last_seen` of a PR as it was just before opening marked it seen: comments newer than this are "new". */
  prSeenBefore: {} as Record<string, string | null>,
  tab: 'transcript' as Tab,
  /** The subagent shown in the transcript tab instead of the task's own conversation (route `/agent/<id>`). */
  agent: null as string | null,
  focus: 'list' as 'list' | 'pane',
  mobilePane: false,
  palette: { open: false, scope: 'all' as PaletteScope, query: '' },
  help: false,
  newTask: { open: false, repoId: null as string | null, prompt: '', followUp: null as { taskId: string; itemId: string } | null },
  /** Picker for a task's permission mode / model / effort (header chips and task.set_* commands). */
  picker: { open: false, field: 'permission_mode' as SettingField, taskId: null as string | null },
  /** GET /api/options (allowed values + defaults); fallback until loaded. */
  options: FALLBACK_OPTIONS as Options,
  composerTick: 0,
  /** Task whose composer should take focus once it is shown (it may not be mounted yet, e.g. a just-started session); cleared by that composer. */
  composerFocusFor: null as string | null,
  /** Texts handed back by an interrupt / withdraw; the open composer for `taskId` appends them (see Composer). */
  restore: { taskId: '', texts: [] as string[], tick: 0 },
  /** A shell run to attach to the composer of `taskId` as a collapsed block ("Send to agent"; see Composer). */
  composerInsert: { taskId: '', text: '', tick: 0 },
  /** Task whose title is being edited inline in the pane header. */
  renaming: null as string | null,
  layout: (lsGet('orochi.diffLayout') as 'split' | 'unified' | null) ?? ('split' as 'split' | 'unified'),
  diff: { mode: 'whole', turn: 1, rangeFrom: 0, rangeTo: 0 } as DiffView,
  diffFiles: [] as string[],
  tray: { open: true, note: '' },
  /** Resolved comments / review threads render as full cards (otherwise a one-line stub); remembered per browser. */
  showResolved: lsGet('orochi.showResolved') === '1',
  toasts: [] as Array<{ id: number; text: string; kind: 'info' | 'error'; action?: ToastAction }>,
  now: Date.now(),
});

setInterval(() => (ui.now = Date.now()), 15_000);
// While a restart is pending, keep the count of running sub-work fresh (the event only fires on changes).
setInterval(() => {
  if (store.drain?.draining) void api.drainStatus().then((d) => (store.drain = d)).catch(() => {});
}, 5_000);
// The host's Claude login can lapse while nothing happens here; look every few minutes.
setInterval(() => void refetchClaudeAuth(), 5 * 60_000);

/** Re-read the host's Claude login (`refresh` skips the daemon's one-minute cache). An older daemon (404) leaves it `null`. */
export async function refetchClaudeAuth(refresh = false) {
  try {
    store.claudeAuth = await api.claudeAuth(refresh);
  } catch { /* older daemon, or offline: the chip stays as it was */ }
}

/** Open the ssh key dialog for `keyFile`, else the first locked key. */
export function openKeyUnlock(keyFile?: string) {
  const k = keyFile ?? lockedKeys(store.keys)[0]?.key_file;
  if (!k) { toast('No ssh key is waiting for a passphrase'); return; }
  ui.keyUnlock = k;
}

/** Re-read the daemon's ssh keys. An older daemon (404) leaves the list empty. */
export async function refetchKeys() {
  try {
    store.keys = await api.keys();
  } catch { /* older daemon, or offline */ }
}

/** Re-read the host's Codex login. An older daemon (404) leaves it `null`. */
export async function refetchCodexAuth(refresh = false) {
  try {
    store.codexAuth = await api.codexAuth(refresh);
  } catch { /* older daemon, or offline */ }
}

/** Re-read the shared Bazel pool's status. An older daemon (404) leaves it `null`. */
export async function refetchBazelPool() {
  try {
    store.bazelPool = await api.bazelPool();
  } catch { /* older daemon, or offline */ }
}

/** Install the shared Bazel pool's executor on the host (as `orochi install`). */
export async function refetchBuilds() {
  try {
    store.builds = await api.builds();
  } catch {
    // Older daemons have no memory gate.
  }
}

export async function installBazelPool() {
  if (ui.whoami.scope === 'mobile') return toast('Installing software on the host is not allowed from a mobile client: run `orochi install` there', 'error');
  try {
    store.bazelPool = await api.bazelPoolInstall();
    toast('Bazel pool executor installed', 'info');
  } catch (e) {
    toast(`Installing the Bazel pool executor failed: ${e instanceof Error ? e.message : String(e)}`, 'error');
    void refetchBazelPool();
    void refetchBuilds();
  }
}

export function openCodexLogin() {
  if (ui.whoami.scope === 'mobile') return toast('Signing the host in to Codex is not allowed from a mobile client: do it on the host', 'error');
  ui.codexLogin = true;
  void refetchCodexAuth(true);
}

export function openClaudeLogin() {
  if (ui.whoami.scope === 'mobile') return toast('Signing the host in to Claude is not allowed from a mobile client: do it on the host', 'error');
  ui.claudeLogin = true;
  void refetchClaudeAuth(true);
}

authHooks.onUnauthorized = (v) => (ui.unauthorized = v);

// ---------- toasts ----------
let toastId = 0;
/** Web build reported by the daemon at the first connect (see webbuild.ts). */
let seenWebBuild: string | null = null;
const toastTimers = new Map<number, ReturnType<typeof setTimeout>>();
export function dismissToast(id: number) {
  clearTimeout(toastTimers.get(id));
  toastTimers.delete(id);
  ui.toasts = ui.toasts.filter((t) => t.id !== id);
}
export interface ToastAction { label: string; run: () => void }
/** `sticky`: stays until dismissed (or its action is used). `ms`: how long it stays otherwise. */
export function toast(text: string, kind: 'info' | 'error' = 'info', opts: { action?: ToastAction; sticky?: boolean; ms?: number } = {}) {
  const arm = (id: number) => {
    clearTimeout(toastTimers.get(id));
    // A toast with an action (Undo) stays long enough to reach it.
    if (!opts.sticky) toastTimers.set(id, setTimeout(() => dismissToast(id), opts.ms ?? (kind === 'error' || opts.action ? 6000 : 2500)));
  };
  // An identical toast that is already visible is refreshed, not stacked.
  // Not one with an action: its action is for a different target (Undo for another task).
  const dup = opts.action ? undefined : ui.toasts.find((t) => t.text === text && t.kind === kind && !t.action);
  if (dup) {
    arm(dup.id);
    return;
  }
  const id = ++toastId;
  ui.toasts.push({ id, text, kind, ...(opts.action ? { action: opts.action } : {}) });
  arm(id);
}
export const errMsg = (e: unknown) => (e instanceof ApiError ? e.message : e instanceof Error ? e.message : String(e));
async function guard<T>(p: Promise<T>): Promise<T | undefined> {
  try {
    return await p;
  } catch (e) {
    toast(errMsg(e), 'error');
    return undefined;
  }
}

// ---------- diff controller (DiffView registers its imperative handlers here) ----------
/** Handlers a files view (the task Diff tab, a PR's Files changed tab) registers; commands drive whichever is mounted. */
export interface FileCtl {
  nextFile?: () => void; prevFile?: () => void;
  scrollToFile?: (path: string) => void;
  /** Collapse / expand the current file (under the cursor, else the one in view). */
  toggleFile?: () => void;
  /** Show / hide the file tree (remembered per browser). */
  toggleTree?: () => void;
  /** Move keyboard focus into the file tree (showing it first). */
  focusTree?: () => void;
  /** File tree focused: move the tree cursor. */
  treeMove?: (delta: number) => void;
  /** File tree focused: jump to the cursor's file in the diff and leave the tree. */
  treeOpen?: () => void;
  /** Half a page down / up. */
  page?: (dir: 1 | -1) => void;
  /** Next / previous find match. */
  findStep?: (dir: 1 | -1) => void;
}

export const prFilesCtl: FileCtl = {};

/** File tree + find state shared by the task Diff tab and the PR Files changed tab. */
export const diffNav = $state({
  /** File tree shown? null = by screen width. Remembered per browser. */
  tree: ((): boolean | null => { const v = lsGet('orochi.diffTree'); return v === '1' ? true : v === '0' ? false : null; })(),
  /** The tree has keyboard focus (j/k move through files, enter jumps, esc leaves). */
  treeFocus: false,
  treeCursor: null as string | null,
  find: { open: false, query: '', index: 0, count: 0, capped: false, error: false, regex: false, focusTick: 0 },
});
export function setDiffTree(on: boolean) {
  diffNav.tree = on;
  lsSet('orochi.diffTree', on ? '1' : '0');
}
/**
 * Open subagent `id` of a task in the pane (its Agent call's tool_use_id; route
 * `#/task/<id>/agent/<id>`). Without one: the latest running subagent, else the latest.
 */
export function openAgent(taskId: string, id?: string | null) {
  const subs = store.tasks[taskId]?.activity?.subagents ?? [];
  const latest = (l: typeof subs) => l.reduce<(typeof subs)[number] | null>((m, w) => (!m || w.started_at > m.started_at ? w : m), null);
  const pick = id ?? latest(subs.filter((w) => w.status === 'running'))?.id ?? latest(subs)?.id;
  if (!pick) return;
  navigate({ kind: 'task', id: taskId, tab: 'transcript', agent: pick });
}
/** Back from a subagent to its task's transcript (or to the subagent that started it). */
export function closeAgent() {
  if (!ui.taskId) return;
  // A nested subagent goes back to the one that started it.
  const use = ui.agent ? subagentUse(store.transcripts[ui.taskId] ?? [], ui.agent) : null;
  const up = use ? parentOf(use) : null;
  navigate({ kind: 'task', id: ui.taskId, tab: 'transcript', ...(up ? { agent: up } : {}) });
}

/**
 * The subagent tree under task rows in the list: tasks the user expanded or collapsed (this session),
 * else expanded while a subagent runs when `subTree.auto` is on (remembered per browser).
 */
export const subTree = $state({
  auto: lsGet('orochi.subTreeAuto') !== '0',
  /** List finished subagents too (else only running ones, and the one open in the pane). */
  done: lsGet('orochi.subTreeDone') === '1',
  open: {} as Record<string, boolean>,
});
/** The subagents of a task the list shows under its row. */
export function listedSubagents(t: Pick<TaskView, 'id' | 'activity'>): SubWork[] {
  return (t.activity?.subagents ?? []).filter((w) => subTree.done || w.status === 'running' || (ui.taskId === t.id && ui.agent === w.id));
}
export function setSubTreeDone(on: boolean) {
  subTree.done = on;
  lsSet('orochi.subTreeDone', on ? '1' : '0');
  toast(on ? 'Finished subagents show in the task list' : 'Only running subagents show in the task list');
}
export function subTreeOpen(t: Pick<TaskView, 'id' | 'activity'>): boolean {
  // One of its subagents is in the pane: keep its row in sight after it finishes.
  if (subTree.open[t.id] === undefined && ui.taskId === t.id && ui.agent) return true;
  return subTree.open[t.id] ?? (subTree.auto && !!t.activity?.subagents.some((w) => w.status === 'running'));
}
export function toggleSubTree(t: Pick<TaskView, 'id' | 'activity'>) {
  subTree.open[t.id] = !subTreeOpen(t);
}
export function setSubTreeAuto(on: boolean) {
  subTree.auto = on;
  subTree.open = {};
  lsSet('orochi.subTreeAuto', on ? '1' : '0');
  toast(on ? 'Running subagents show under their task' : 'Subagents show under a task only when you expand it');
}
/** Handlers of the DOM-text find (task transcript, PR overview, Rules, Repos), registered by PaneFind while it is mounted. */
export const paneFindCtl: { step?: (dir: 1 | -1) => void } = {};
export function openFind() {
  diffNav.find.open = true;
  diffNav.find.focusTick++;
  ui.focus = 'pane';
}
export function closeFind() {
  diffNav.find.open = false;
  diffNav.find.query = '';
  diffNav.find.index = 0;
  diffNav.find.count = 0;
  diffNav.find.capped = false;
  diffNav.find.error = false;
}

export const diffCtl: FileCtl & {
  nextHunk?: () => void; prevHunk?: () => void;
  /** Cursor to the first / last row. */
  edge?: (end: boolean) => void;
  /** Freeze / unfreeze live updates of the diff (the `f` key). */
  freeze?: () => void;
  /** Leave a freeze for the changes since the turn it was pinned to (`F`). */
  sinceFrozen?: () => void;
  /** M2: move the line cursor (extends the range in select mode). */
  move?: (delta: number) => void;
  /** M2: enter/leave line-select mode at the cursor (or hovered / first visible line). */
  select?: () => void;
  /** M2: open the comment editor for the selected range (or the cursor line). */
  comment?: () => void;
  /** M2: where the comment editor should anchor a reply to `c` in the current view. */
  viewOf?: () => ViewSnapshot;
  /** Unmark a file as viewed (no-op if it is not), so its comments are on screen. */
  unviewFile?: (path: string) => void;
} = {};

/** The diff freeze (`f`), outside DiffView so a tab switch keeps it. */
export const diffFreeze = $state({ pin: null as DiffPin | null });

/** M2: diff line cursor, selection and the inline comment editor. Lives outside DiffView so commands can drive it. */
export interface CommentEditor {
  mode: 'new' | 'edit' | 'reply';
  /** Anchor for `new`/`reply` (what gets POSTed). */
  anchor?: CommentAnchor;
  quote?: string[];
  /** Row key (`path:side:endLine`) under which the editor renders. */
  endKey?: string;
  commentId?: string;
  replyTo?: string;
  /** A comment on this report item (docs/report.md): the Report tab renders the editor, not the diff. */
  reportItem?: string;
  text: string;
}
export const diffSel = $state({
  cursor: null as LineAnchor | null,
  select: null as null | { anchor: LineAnchor; head: LineAnchor },
  editor: null as CommentEditor | null,
  /** Comment id the diff view should scroll to and focus once it is rendered. */
  jumpTo: null as string | null,
});
/** What the Report tab should reveal once rendered: an item (selected, opened, scrolled to), and a comment
 * on it to focus. Set by `jumpToComment` / `openReportItem`; the Report tab clears it. */
export const reportJump = $state({ item: null as string | null, comment: null as string | null });

// ---------- desktop notifications ----------
// Daemon `notification` events become browser Notifications (macOS shows them natively) while the
// app is in the background. The toggle is per device (localStorage), off by default.
const notifyApi = () => (typeof Notification === 'undefined' ? null : Notification);
export const desktop = $state({
  enabled: readEnabled(),
  permission: notifyApi()?.permission as Permission | undefined,
  /** What happened to the last `notification` event (shown in the bell's tooltip). */
  last: null as LastNotify | null,
});

// The native Mac app injects a Notification shim backed by UNUserNotificationCenter; it works over plain http.
const nativeBridge = () => !!(window as { webkit?: { messageHandlers?: { notify?: unknown } } }).webkit?.messageHandlers?.notify;

export function desktopSupport(): Support {
  return support({
    hasApi: !!notifyApi(),
    secure: nativeBridge() || (typeof window !== 'undefined' && window.isSecureContext !== false),
    permission: desktop.permission,
  });
}

/** Turn desktop notifications on (asking for permission from this user gesture) or off. */
export async function setDesktopNotify(on: boolean) {
  if (!on) {
    desktop.enabled = false;
    writeEnabled(false);
    toast('Desktop notifications off');
    return;
  }
  let s = desktopSupport();
  if (s.state === 'default') {
    try {
      desktop.permission = (await notifyApi()!.requestPermission()) as Permission;
    } catch {
      /* older browsers; fall through to the permission check */
    }
    s = desktopSupport();
  }
  if (s.state !== 'granted') {
    toast(s.note, 'error');
    return;
  }
  desktop.enabled = true;
  writeEnabled(true);
  toast('Desktop notifications on');
}
export const toggleDesktopNotify = () => setDesktopNotify(!desktop.enabled);

/** Post a notification now, whatever the focus (command "Send a test desktop notification"). */
export function testDesktopNotify() {
  if (!desktop.enabled) return toast('Desktop notifications are off in this window: click the bell first', 'error');
  showDesktopNotification({ kind: 'test', title: 'orochi test notification', body: 'Desktop notifications work in this window.', route: '' }, true);
  toast(lastNotifyText(desktop.last));
}

function showDesktopNotification(e: { kind: string; title: string; body: string; route: string }, force = false) {
  const N = notifyApi();
  if (!N) {
    desktop.last = { at: Date.now(), title: e.title, skipped: 'this browser has no Notification API' };
    return;
  }
  desktop.permission = N.permission as Permission;
  const input = { enabled: desktop.enabled, permission: desktop.permission, visibility: document.visibilityState, hasFocus: document.hasFocus(), route: e.route, current: location.hash };
  const skipped = force ? skipReason({ ...input, hasFocus: false }) : skipReason(input);
  desktop.last = { at: Date.now(), title: e.title, skipped };
  if (skipped) return;
  try {
    const n = new N(e.title, { body: e.body, tag: notifyTag(e.kind, e.route) });
    n.onclick = () => {
      window.focus();
      const r = safeRoute(e.route);
      if (r) location.hash = r;
      n.close();
    };
  } catch (err) {
    // Some platforms only allow notifications through a service worker.
    desktop.last = { ...desktop.last!, error: err instanceof Error ? err.message : String(err) };
  }
}

// ---------- sync ----------
const transcriptLoaded = new Set<string>();

export function startSync(): () => void {
  applyRoute(parseHash(location.hash));
  window.addEventListener('hashchange', onHashChange);
  const stop = api.connectEvents({
    onOpen() {
      ui.conn = 'open';
      void refetchAll();
      void loadOptions();
    },
    onClose() {
      ui.conn = 'closed';
    },
    onEvent(e) {
      if (e.type === 'hello') {
        const r = checkWebBuild(seenWebBuild, e.web_build);
        seenWebBuild = r.seen;
        if (r.reload) {
          location.reload();
          return;
        }
      }
      if (e.type === 'repo_removed') removedRepos.add(e.repo_id);
      const fx = applyEvent(store, e);
      if (e.type === 'transcript_appended') liveDuringFetch.get(e.entry.task_id)?.add(e.entry.seq);
      // A rewind marks turns rewound: their list is not in any event.
      if (e.type === 'transcript_appended' && e.entry.type === 'rewind' && store.turns[e.entry.task_id]) void refetchTurns(e.entry.task_id);
      // An archive in flight stays hidden while the daemon streams updates for the task.
      if (e.type === 'task_updated' && finishing[e.task.id] && !store.tasks[e.task.id]?.archived_at) {
        store.tasks[e.task.id] = { ...store.tasks[e.task.id], archived_at: new Date().toISOString() };
      }
      if (e.type === 'task_removed' || (e.type === 'task_updated' && e.task.archived_at)) freeArchived();
      if (fx.refetchInbox) scheduleInbox();
      if (fx.refetchRules) void refetchRules();
      if (fx.refetchUsage) scheduleUsage();
      if (fx.repoReady) onRepoReady(fx.repoReady);
      if (fx.repoFailed) onRepoFailed(fx.repoFailed);
      if (e.type === 'notification') showDesktopNotification(e);
      if (e.type === 'inbox_changed' && ui.listMode === 'ignoring') void refetchIgnoring();
    },
  });
  return () => {
    window.removeEventListener('hashchange', onHashChange);
    stop();
  };
}

let inboxTimer: ReturnType<typeof setTimeout> | undefined;
function scheduleInbox() {
  clearTimeout(inboxTimer);
  inboxTimer = setTimeout(() => void refetchInbox(), 120);
}
export async function refetchInbox() {
  try {
    store.inbox = await api.inbox();
  } catch { /* surfaced by refetchAll / auth state */ }
}

/** Repos removed while this page is open (ids are never reused): a list requested before the removal must not bring one back. */
const removedRepos = new Set<string>();
const withoutRemoved = (repos: Repo[]) => repos.filter((r) => !removedRepos.has(r.id));

export async function refetchAll() {
  try {
    const [tasks, repos, inbox, perms, prs, people, forge, drain, usage, who] = await Promise.all([
      api.listTasks({ archived: archivedWanted() ? 'all' : undefined }), api.listRepos(), api.inbox(), api.listPermissions(),
      api.listPrs({ state: 'all' }).catch(() => [] as PrView[]), api.listPeople().catch(() => []), api.forgeStatus().catch(() => []),
      api.drainStatus().catch(() => null),
      api.usage().catch(() => null),
      api.whoami().catch(() => null),
    ]);
    const open = ui.taskId && !tasks.some((t) => t.id === ui.taskId) ? await api.getTask(ui.taskId).catch(() => null) : null;
    store.tasks = Object.fromEntries(tasks.map((t) => [t.id, t]));
    archivedLoaded = archivedWanted();
    // Keep the open task (e.g. an archived one while "show archived" is off) instead of letting it vanish.
    if (open) store.tasks[open.id] = open;
    store.repos = withoutRemoved(repos);
    store.inbox = inbox;
    store.permissions = Object.fromEntries(perms.map((p) => [p.id, p]));
    store.prs = Object.fromEntries(prs.map((p) => [prKey(p), p]));
    store.people = people;
    store.forge = forge;
    store.drain = drain;
    // Not awaited: `claude auth status` can take a moment and nothing else waits on it.
    void refetchClaudeAuth();
    void refetchCodexAuth();
    void refetchBazelPool();
    void refetchKeys();
    store.usage = usage;
    if (who) ui.whoami = who;
    if (ui.rulesOpen) void refetchRules(true);
    if (ui.listMode === 'ignoring') void refetchIgnoring();
    if (ui.prRef) void loadPr(ui.prRef, false);
    if (ui.taskId) await loadTask(ui.taskId, true);
    if (ui.taskId && !store.tasks[ui.taskId] && !ui.missing) ui.missing = { what: 'task', label: ui.taskId, message: 'This task does not exist (or was deleted).' };
    if (!ui.loaded) {
      ui.loaded = true;
      if (!listPickedByUser) revealRoute(currentRoute());
      syncCursorToRoute();
    }
  } catch (e) {
    if (!(e instanceof ApiError && e.status === 401)) toast(errMsg(e), 'error');
  }
}

// ---------- client cache (stale-while-revalidate) ----------
// Transcript/turns/comments live in `store` (events keep them current); at most MAX_CACHED_TASKS tasks are kept,
// least recently opened first out, and archived tasks are let go as soon as they are not open. Diffs and PR file lists live in bounded LRUs keyed by what they depend on.
const MAX_CACHED_TASKS = 20;
const taskLru = new Lru<true>(MAX_CACHED_TASKS, (id) => {
  // The open task stays, and stays tracked, so it can still be evicted once closed.
  if (id === ui.taskId) taskLru.set(id, true);
  else freeTask(id);
});
function freeTask(id: string) {
  taskLru.delete(id);
  transcriptLoaded.delete(id);
  delete taskRevalidatedAt[id];
  delete completionCache[`task:${id}`];
  dropTaskData(store, id);
  diffCache.invalidate(`${id}|`);
}
/** Free the archived (or removed) tasks still held, except the open one. */
function freeArchived() {
  for (const id of taskLru.keys()) {
    if (id !== ui.taskId && (!store.tasks[id] || store.tasks[id].archived_at)) freeTask(id);
  }
}
/** PR details kept; the open one always stays. */
const prLru = new Lru<true>(50, (k) => {
  if (ui.prRef && prKey(ui.prRef) === k) prLru.set(k, true);
  else delete store.prDetail[k];
});
function putPrDetail(k: string, d: (typeof store.prDetail)[string]) {
  store.prDetail[k] = d;
  prLru.set(k, true);
}
/** Task diffs by `task|from|to`; the live views are revalidated whenever the diff version bumps. */
export const diffCache = createSwr<DiffResponse>(24);
/** PR changed files by `pr|head_sha` (a new head is a new key). */
export const prFilesCache = createSwr<PrDiffResponse>(12);
export const diffCacheKey = (id: string, from: string, to: string) => `${id}|${from}|${to}`;
/** `signal` cancels this caller's interest; the request stops once every caller holding it has (`Swr.load`). */
export const loadDiff = (id: string, from: string, to: string, fresh = false, signal?: AbortSignal) =>
  diffCache.load(diffCacheKey(id, from, to), (s) => api.diff(id, { from, to }, s), { fresh, signal });
export const prFilesKey = (ref: PrRef, headSha: string) => `${prKey(ref)}|${headSha}`;
/** `signal` as for `loadDiff`. */
export const loadPrFiles = (ref: PrRef, headSha: string, signal?: AbortSignal) =>
  prFilesCache.load(prFilesKey(ref, headSha), (s) => api.prDiff(ref, s), { signal });

const taskInflight = new Map<string, Promise<void>>();
const taskRevalidatedAt: Record<string, number> = {};
const REVALIDATE_AFTER_MS = 8000;

/**
 * Load a task's transcript/turns/comments. A task already loaded is shown from the store as is and refreshed
 * in the background (incrementally, at most every few seconds) instead of being skipped.
 */
export function loadTask(id: string, force = false): Promise<void> {
  taskLru.set(id, true);
  store.transcripts[id] ??= []; // held from here on: live events are kept (`isHeld`)
  const loaded = transcriptLoaded.has(id);
  if (loaded && !force && Date.now() - (taskRevalidatedAt[id] ?? 0) < REVALIDATE_AFTER_MS) return Promise.resolve();
  const running = taskInflight.get(id);
  if (running) return running;
  const p = fetchTask(id).finally(() => taskInflight.delete(id));
  taskInflight.set(id, p);
  return p;
}
/** Per task with a transcript fetch in flight: seqs that live events updated meanwhile. */
const liveDuringFetch = new Map<string, Set<number>>();
async function fetchTask(id: string) {
  const live = new Set<number>();
  liveDuringFetch.set(id, live);
  try {
    const list = store.transcripts[id];
    if (!list) return;
    const after = transcriptLoaded.has(id) ? refreshAfter(list) : 0;
    const [entries, turns, comments, report] = await Promise.all([
      fetchAllEntries((a, l) => api.transcript(id, a, l), after), api.turns(id), api.listComments(id),
      // The report is extra: a failure to load it must not fail the task.
      api.listReport(id).catch(() => null),
    ]);
    // Freed while the request ran: do not bring it back. Opened again since: `entries` may be only the tail.
    if (store.transcripts[id] !== list) return void (await fetchTask(id));
    if (report) store.report[id] = report;
    mergeFetched(list, entries, live);
    store.turns[id] = turns;
    store.comments[id] = comments;
    transcriptLoaded.add(id);
    taskRevalidatedAt[id] = Date.now();
  } catch (e) {
    if (ui.taskId === id && e instanceof ApiError && e.status === 404) ui.missing = { what: 'task', label: id, message: errMsg(e) };
    else if (ui.taskId === id || !transcriptLoaded.has(id)) toast(errMsg(e), 'error');
  } finally {
    if (liveDuringFetch.get(id) === live) liveDuringFetch.delete(id);
  }
}

/** Warm the caches for the task / PR the list cursor rests on (debounced, deduped, errors ignored). */
const prefetchRest = debounceByKey(180);
export function prefetchFor(it: { taskId?: string | null; pr?: PrRef | null } | null) {
  const key = it?.taskId ? `t:${it.taskId}` : it?.pr ? `p:${prKey(it.pr)}` : null;
  prefetchRest(key, () => {
    if (!it) return;
    if (it.taskId) {
      if (it.pr && !store.prDetail[prKey(it.pr)]) void loadPr(it.pr, false);
      if (it.taskId === ui.taskId) return;
      void loadTask(it.taskId);
      if (ui.tab === 'diff') void loadDiff(it.taskId, 'base', 'live').catch(() => {});
    } else if (it.pr) {
      const k = prKey(it.pr);
      const head = store.prs[k]?.head_sha;
      if (!store.prDetail[k]) void loadPr(it.pr, false);
      if (head) void loadPrFiles(it.pr, head).catch(() => {});
    }
  });
}

/** Keep a pasted token in memory (a reload loses it) and load everything again with it. */
export function saveToken(t: string) {
  setToken(t.trim());
  ui.unauthorized = false;
  void refetchAll();
}

// ---------- derived helpers ----------
export function sections(mode: ListMode = ui.listMode): Section[] {
  return buildSections(mode, store.tasks, store.inbox, store.repos, ui.filter, false, {
    prs: store.prs, showSnoozed: ui.showSnoozed, showArchived: ui.showArchived, ignoring: ui.ignoring, now: ui.now, sort: ui.prSort, taskSort: ui.taskSort, colSort: ui.listMode === 'prs' ? ui.prColSort : null,
    groupByRepo: isGrouped(mode),
    me: Object.fromEntries(store.forge.map((f) => [f.id, f.me])),
  });
}
/** Is this list (Tasks or PRs) currently grouped by repo? */
export const isGrouped = (mode: ListMode = ui.listMode): boolean => (mode === 'tasks' || mode === 'prs') && ui.groupRepo[mode];
/** Toggle grouping by repo for the list on screen (Tasks or PRs). */
export function toggleGroupByRepo() {
  const m = ui.listMode;
  if (m !== 'tasks' && m !== 'prs') return toast('Group by repo applies to the Tasks and PRs lists');
  ui.groupRepo[m] = !ui.groupRepo[m];
  lsSet(`orochi.groupRepo.${m}`, ui.groupRepo[m] ? '1' : '0');
  resetCursor();
  toast(ui.groupRepo[m] ? 'Grouped by repo' : 'Not grouped');
}
/** Collapsing applies to the PRs view with the table on (not while sorting by column), to the Tasks list (Mine / Others' PRs, or by repo) and to any list grouped by repo; never while filtering. */
export const collapseActive = (): boolean =>
  !ui.filter.trim() && ((ui.listMode === 'prs' && ((ui.prTable && !ui.prColSort) || ui.groupRepo.prs)) || ui.listMode === 'tasks');
/** Subtask folding applies to the Tasks list, never while filtering (a match is never hidden). */
const subtaskFoldActive = (): boolean => ui.listMode === 'tasks' && !ui.filter.trim();
/** `secs` with the rows under folded tasks left out: the rows the list draws (section folding is applied by the list itself). */
export const foldSubtasks = (secs: Section[]): Section[] => (subtaskFoldActive() ? collapseSubtasks(secs, ui.collapsedTasks) : secs);
export function visibleSections(): Section[] {
  const s = foldSubtasks(sections());
  if (inboxCollapseActive()) return applyCollapsed(s, ui.inboxCollapsed.filter((x) => INBOX_COLLAPSIBLE.includes(x)));
  return collapseActive() ? applyCollapsed(s, ui.collapsedSecs) : s;
}
/** The inbox's team sections collapse unless a filter is active (matches stay visible). */
export const inboxCollapseActive = (): boolean => ui.listMode === 'inbox' && !ui.filter.trim();
export const isCollapsed = (id: string): boolean =>
  ui.listMode === 'inbox'
    ? inboxCollapseActive() && INBOX_COLLAPSIBLE.includes(id) && ui.inboxCollapsed.includes(id)
    : collapseActive() && !UNCOLLAPSIBLE.has(id) && ui.collapsedSecs.includes(id);
export function toggleSection(id: string) {
  if (ui.listMode === 'inbox') {
    if (!INBOX_COLLAPSIBLE.includes(id)) return;
    ui.inboxCollapsed = toggleCollapsed(ui.inboxCollapsed, id);
    lsSet('orochi.inboxCollapsed', JSON.stringify(ui.inboxCollapsed));
    return;
  }
  ui.collapsedSecs = toggleCollapsed(ui.collapsedSecs, id);
  lsSet('orochi.prCollapsed', JSON.stringify(ui.collapsedSecs));
}
/** Is `taskId`'s row folding its subtasks away? */
export const subtasksFolded = (taskId: string): boolean => subtaskFoldActive() && ui.collapsedTasks.includes(taskId);
/** Fold or unfold the subtasks under a task's row in the Tasks list. */
export function toggleSubtasks(taskId: string) {
  // Forget tasks that are gone, so the stored list does not grow forever.
  const known = ui.collapsedTasks.filter((id) => store.tasks[id]);
  ui.collapsedTasks = toggleCollapsed(known, taskId);
  lsSet('orochi.collapsedTasks', JSON.stringify(ui.collapsedTasks));
}
/** Collapse or expand the section the cursor row is in. */
export function toggleCursorSection() {
  const id = sectionOfKey(sections(), ui.cursorKey);
  if (id) toggleSection(id);
}
export const items = (): ListItem[] => flatItems(visibleSections());

// ---------- list cursor: a stable row key, resolved to an index on demand ----------
/** Index of the cursor row in the current list (-1 when the list is empty). */
export function cursorIndex(list: ListItem[] = items()): number {
  return resolveCursor(list.map((i) => i.key), ui.cursorKey, ui.cursorAt);
}
export const cursorItem = (): ListItem | null => items()[cursorIndex()] ?? null;
export function setCursorKey(key: string | null, at = 0) {
  ui.cursorKey = key;
  ui.cursorAt = at;
}
export function setCursor(idx: number) {
  const list = items();
  const i = Math.max(0, Math.min(list.length - 1, idx));
  setCursorKey(list[i]?.key ?? null, Math.max(0, i));
}
export function moveCursor(delta: number) {
  const list = items();
  const i = stepCursor(list.map((x) => x.key), ui.cursorKey, ui.cursorAt, delta);
  if (i >= 0) setCursorKey(list[i].key, i);
}
export const resetCursor = () => setCursorKey(null, 0);
/** Point the cursor at the row that opens the current route (no-op if the list has no such row). */
function syncCursorToRoute() {
  const list = items();
  const i = indexForRoute(list, currentRoute());
  if (i >= 0) setCursorKey(list[i].key, i);
}
export const currentTask = (): TaskView | null => (ui.taskId ? (store.tasks[ui.taskId] ?? null) : null);
export const repoName = (id: string) => store.repos.find((r) => r.id === id)?.name ?? '';

export function pendingFor(taskId: string) {
  return Object.values(store.permissions)
    .filter((p) => p.task_id === taskId)
    .sort((a, b) => (a.requested_at < b.requested_at ? -1 : 1));
}

/** The permission `y`/`x` act on: cursor item in the list, else the open task's oldest pending one. */
export function focusedPermissionId(): string | null {
  if (ui.focus === 'list') {
    const it = cursorItem();
    if (it?.inbox?.permission_id && store.permissions[it.inbox.permission_id]) return it.inbox.permission_id;
    if (it?.taskId) return pendingFor(it.taskId)[0]?.id ?? null;
  }
  if (ui.taskId) return pendingFor(ui.taskId)[0]?.id ?? null;
  return null;
}

// ---------- actions ----------
export function setShowArchived(v: boolean) {
  ui.showArchived = v;
  resetCursor();
  lsSet('orochi.showArchived', v ? '1' : '0');
  void refetchAll();
}
export const toggleShowArchived = () => setShowArchived(!ui.showArchived);
/** Archived tasks are fetched while "show archived" is on or the filter has `is:archived`. */
export const archivedWanted = (): boolean => ui.showArchived || wantsArchived(ui.filter);
let archivedLoaded = false;
/** Fetch archived tasks once the filter asks for them (`is:archived`), merging them into the store. */
export async function ensureArchivedTasks() {
  if (archivedLoaded || ui.showArchived) return;
  archivedLoaded = true;
  try {
    const all = await api.listTasks({ archived: 'all' });
    for (const t of all) if (!store.tasks[t.id]) store.tasks[t.id] = t;
  } catch {
    archivedLoaded = false;
  }
}

/** Set once the user picks a list, so the first-load reveal never overrides their choice. */
let listPickedByUser = false;

export function setListMode(m: ListMode, opts: { auto?: boolean } = {}) {
  if (!opts.auto) listPickedByUser = true;
  if (ui.listMode === m) return;
  ui.listMode = m;
  resetCursor();
  lsSet('orochi.listMode', m);
  if (m === 'ignoring') void refetchIgnoring();
}

export function setPrSort(v: PrSort) {
  ui.prSort = v;
  ui.prColSort = null;
  resetCursor();
  lsSet('orochi.prSort', v);
  toast(`PR order: ${PR_SORT_LABEL[v]}`);
}
export function setTaskSort(v: TaskSort) {
  ui.taskSort = v;
  resetCursor();
  lsSet('orochi.taskSort', v);
  toast(`Task order: ${TASK_SORT_LABEL[v]}`);
}
/** PR table header click: Updated uses the PrSort modes; other columns toggle asc / desc / off. */
export function sortTableBy(col: PrCol | 'updated') {
  resetCursor();
  if (col === 'updated') {
    setPrSort(ui.prSort === 'newest' ? 'oldest' : 'newest');
    return;
  }
  const cur = ui.prColSort;
  ui.prColSort = !cur || cur.col !== col ? { col, dir: 'asc' } : cur.dir === 'asc' ? { col, dir: 'desc' } : null;
}
export function setPrTable(v: boolean) {
  ui.prTable = v;
  lsSet('orochi.prTable', v ? '1' : '0');
}
/** Hide or show the left list column (desktop layout); remembered per browser. */
export function setListHidden(v: boolean) {
  ui.listHidden = v;
  lsSet('orochi.listHidden', v ? '1' : '0');
  if (!v) return;
  if (ui.focus === 'list') ui.focus = 'pane';
}
export function setListW(w: number | null) {
  ui.listW = w;
  try { if (w == null) localStorage.removeItem('orochi.listW'); else localStorage.setItem('orochi.listW', String(Math.round(w))); } catch { /* ignore */ }
}
export function cyclePrSort() {
  setPrSort(PR_SORTS[(PR_SORTS.indexOf(ui.prSort) + 1) % PR_SORTS.length]);
}

export function setShowResolved(v: boolean) {
  ui.showResolved = v;
  lsSet('orochi.showResolved', v ? '1' : '0');
}
export const toggleShowResolved = () => setShowResolved(!ui.showResolved);

export function setShowSnoozed(v: boolean) {
  ui.showSnoozed = v;
  lsSet('orochi.showSnoozed', v ? '1' : '0');
}

export async function refetchIgnoring() {
  try {
    ui.ignoring = await api.ignoring();
  } catch { /* surfaced elsewhere */ }
}

// ---------- navigation: the route is the single source of truth ----------
// `taskId` / `prRef` / `rulesOpen` are only ever written by `navigate` (and delete). The URL hash,
// the pane and the highlighted list row are all derived from them, so they cannot disagree.

/** What the pane shows right now, as a route. */
export function currentRoute(): Route {
  if (ui.rulesOpen) return { kind: 'rules' };
  if (ui.reposOpen) return { kind: 'repos' };
  if (ui.forgeOpen) return { kind: 'forge' };
  if (ui.prRef) return { kind: 'pr', ref: ui.prRef };
  if (ui.taskId) return { kind: 'task', id: ui.taskId, tab: ui.tab, ...(ui.agent && ui.tab === 'transcript' ? { agent: ui.agent } : {}) };
  return { kind: 'none' };
}
export const paneOpen = () => currentRoute().kind !== 'none';

function writeHash(r: Route) {
  if (typeof location === 'undefined') return;
  if (r.kind === 'none' && (location.hash === '' || location.hash === '#/')) return;
  const h = hashFor(r);
  if (location.hash !== h) location.hash = h;
}

/** Back/forward and manual hash edits: adopt the URL unless it already describes the current state. */
function onHashChange() {
  const r = parseHash(location.hash);
  const cur = currentRoute();
  if (r.kind === 'task' && cur.kind === 'task' && r.id === cur.id) {
    ui.tab = r.tab ?? 'transcript'; // Back/forward between the task's tabs (and its subagents)
    ui.agent = r.agent ?? null;
    return;
  }
  if (routeEquals(r, cur) || (r.kind === 'inbox' && cur.kind === 'none' && ui.listMode === 'inbox')) return;
  navigate(r, { push: false, reveal: true });
}

export function applyRoute(r: Route) {
  navigate(r, { push: false, reveal: true });
}

/** Pick a list mode that actually contains the opened item (deep links, history). */
function revealRoute(r: Route) {
  if (r.kind === 'none' || r.kind === 'inbox' || r.kind === 'rules' || r.kind === 'repos' || r.kind === 'forge') return;
  if (indexForRoute(items(), r) >= 0) return;
  const candidates: ListMode[] = r.kind === 'task' ? ['inbox', 'tasks'] : ['inbox', 'prs'];
  for (const m of candidates) {
    if (indexForRoute(flatItems(sections(m)), r) >= 0) {
      setListMode(m, { auto: true });
      return;
    }
  }
}

export interface NavOpts {
  /** Give the pane keyboard focus (default true). */
  focusPane?: boolean;
  /** Write a history entry (default true; false when the change came from the URL). */
  push?: boolean;
  /** Switch the list to a mode that contains the item if the current one does not. */
  reveal?: boolean;
}

export function navigate(r: Route, opts: NavOpts = {}) {
  const prev = currentRoute();
  const same = routeEquals(prev, r);
  ui.missing = null;
  ui.renaming = null;
  ui.taskId = null;
  ui.prRef = null;
  ui.rulesOpen = false;
  ui.reposOpen = false;
  ui.forgeOpen = false;
  ui.agent = null;
  switch (r.kind) {
    case 'task':
      if (prev.kind !== 'task' || prev.id !== r.id) {
        ui.prTab = 'overview';
        ui.diff = { mode: 'whole', turn: 1, rangeFrom: 0, rangeTo: 0 };
        ui.diffFiles = [];
        diffSel.cursor = null;
        diffSel.select = null;
        diffSel.editor = null;
        diffFreeze.pin = null;
      }
      ui.tab = r.tab ?? (prev.kind === 'task' && prev.id === r.id ? ui.tab : 'transcript');
      ui.taskId = r.id;
      if (r.agent && ui.tab === 'transcript') ui.agent = r.agent;
      void loadTask(r.id);
      void ensureTask(r.id);
      break;
    case 'pr':
      if (prev.kind !== 'pr' || !same) ui.prTab = 'overview';
      ui.prRef = refOf(r.ref);
      void loadPr(r.ref, true);
      break;
    case 'rules':
      ui.rulesOpen = true;
      void refetchRules(true);
      break;
    case 'repos':
      ui.reposOpen = true;
      void refreshRepos();
      break;
    case 'forge':
      ui.forgeOpen = true;
      break;
    case 'inbox':
      setListMode('inbox');
      break;
    default:
      break;
  }
  freeArchived();
  const pane = r.kind === 'task' || r.kind === 'pr' || r.kind === 'rules' || r.kind === 'repos' || r.kind === 'forge';
  ui.mobilePane = pane;
  ui.focus = pane && (opts.focusPane ?? true) ? 'pane' : 'list';
  if (opts.reveal) revealRoute(r);
  syncCursorToRoute();
  if (opts.push ?? true) writeHash(currentRoute());
}

/** Close the pane and go back to the bare list (Esc from the list, the mobile back button). */
export const closePane = () => navigate({ kind: 'none' }, { focusPane: false });

async function ensureTask(id: string) {
  if (store.tasks[id] || !ui.loaded) return; // before the first load, refetchAll resolves it
  try {
    store.tasks[id] = await api.getTask(id);
  } catch (e) {
    if (ui.taskId === id && !store.tasks[id]) ui.missing = { what: 'task', label: id, message: errMsg(e) };
  }
}

// ---------- M3: PRs ----------
export const prFor = (ref: PrRef | null): PrView | null => (ref ? (store.prs[prKey(ref)] ?? null) : null);
export const refOf = (p: PrRef): PrRef => ({ forge: p.forge, owner: p.owner, repo: p.repo, number: p.number });
/** PR linked to a task (tasks.pr_number + repo), via `PrView.task_ids`. */
export const prForTask = (taskId: string): PrView | null =>
  Object.values(store.prs).find((p) => p.task_ids.includes(taskId)) ?? null;
export const prLabel = (p: PrRef) => `${p.owner}/${p.repo}#${p.number}`;

export function openPr(ref: PrRef, opts: { focusPane?: boolean } = {}) {
  navigate({ kind: 'pr', ref: refOf(ref) }, opts);
}

/** Fetch PR detail into the store. `markSeen` also calls POST .../seen (opening a PR counts as looking at it). */
const markedAt: Record<string, number> = {};
const prInflight = createInflight(8000);
export function loadPr(ref: PrRef, markSeen: boolean): Promise<void> {
  const k = prKey(ref);
  // The route change and the detail view both ask on open: share one request (and one failure). A request
  // that hangs (the daemon busy starting a session) must not pin the PR's page to "loading" for good.
  return prInflight.run(k, () => fetchPr(ref, k, markSeen));
}
async function fetchPr(ref: PrRef, k: string, markSeen: boolean) {
  if (markSeen && Date.now() - (markedAt[k] ?? 0) < 3000) markSeen = false;
  if (markSeen) markedAt[k] = Date.now();
  try {
    const d = await api.getPr(ref);
    putPrDetail(k, d);
    const { detail: _d, events: _e, ...view } = d;
    store.prs[k] = view;
    if (markSeen) ui.prSeenBefore[k] = d.last_seen;
    if (ui.prRef && prKey(ui.prRef) === k) ui.missing = null;
  } catch (e) {
    const open = !!ui.prRef && prKey(ui.prRef) === k;
    // A PR the user is looking at that cannot be loaded gets one clear empty state, not a spinner plus toasts.
    if (open && !store.prDetail[k]) ui.missing = { what: 'pull request', label: prLabel(ref), message: errMsg(e) };
    else toast(errMsg(e), 'error');
    return;
  }
  if (markSeen) {
    const v = await api.prSeen(ref).catch(() => null);
    if (v) store.prs[k] = v;
  }
}

/** Mark a PR read (clears its unseen dot and new-comment count) or unread, without opening it. */
export async function setPrSeen(ref: PrRef, seen: boolean) {
  const v = await guard(seen ? api.prSeen(ref) : api.prUnseen(ref));
  if (v) {
    const k = prKey(ref);
    store.prs[k] = v;
    if (!seen) delete ui.prSeenBefore[k];
    toast(seen ? 'Marked as seen' : 'Marked as unread');
    void refetchInbox();
  }
}

/** Ask to decline my review request on `ref` (confirm first). */
export function requestDeclineReview(ref: PrRef) {
  const a = reviewRequestActions(prFor(ref));
  if (!a.decline) return toast('No review is requested of you personally', 'error');
  ui.confirmReviewRemoval = { ref, team: null, choices: [], busy: false };
}

/** Ask to remove one of my requested teams from `ref`; with several, the dialog asks which. */
export function requestRemoveTeamRequest(ref: PrRef, team?: string) {
  const a = reviewRequestActions(prFor(ref));
  if (team && a.teams.includes(team)) {
    ui.confirmReviewRemoval = { ref, team, choices: [team], busy: false };
    return;
  }
  if (!a.teams.length) return toast('None of your teams has a review requested here', 'error');
  ui.confirmReviewRemoval = { ref, team: a.teams.length === 1 ? a.teams[0] : null, choices: a.teams, busy: false };
}

/** Confirm: `team` picks among `choices` (omit for the single / personal case). */
export async function confirmRemoveReviewRequest(team?: string) {
  const c = ui.confirmReviewRemoval;
  if (!c || c.busy) return;
  const t = team ?? c.team;
  if (c.choices.length && !t) return;
  c.busy = true;
  const body: RemoveReviewRequestBody = t ? { team: t } : { me: true };
  const v = await guard(api.prRemoveReviewRequest(c.ref, body));
  ui.confirmReviewRemoval = null;
  if (v) {
    store.prs[prKey(c.ref)] = v;
    toast(t ? `Removed team/${t} from the review request` : 'Review declined');
    void refetchInbox();
  }
}
export const cancelRemoveReviewRequest = () => (ui.confirmReviewRemoval = null);

/** Re-fetch just this PR from the forge now. */
/** Is `p` watched right now (kept although no search may match it)? */
export const isWatched = (p: Pick<PrView, 'watch_until'> | null | undefined, now = Date.now()): boolean =>
  !!p?.watch_until && Date.parse(p.watch_until) > now;

/** Watch `ref` for 30 days, or stop watching it. */
export async function setPrWatch(ref: PrRef, on: boolean) {
  const v = await guard(on ? api.prWatch(ref) : api.prUnwatch(ref));
  if (v) {
    store.prs[prKey(ref)] = v;
    toast(on ? 'Watching this PR for 30 days' : 'Stopped watching; it goes at the next sync unless you are involved');
  }
}

/** Watch any PR by link (fetched first when orochi does not have it), then open it. */
export async function watchPrLink(url: string) {
  const v = await guard(api.prWatchLink(url));
  if (v) {
    store.prs[prKey(v)] = v;
    toast(`Watching ${v.owner}/${v.repo}#${v.number} for 30 days`);
    openPr(v);
  }
}

export async function refreshPr(ref: PrRef) {
  const k = prKey(ref);
  const d = await guard(api.prRefresh(ref));
  if (d) {
    putPrDetail(k, d);
    const { detail: _d, events: _e, ...view } = d;
    store.prs[k] = view;
    toast('PR refreshed from the forge');
    void refetchInbox();
  }
}

/** Reopen the PR's unfinished session of `kind` if there is one, else start a new one. */
export async function openOrStartPrTask(ref: PrRef, kind: 'review' | 'work') {
  const t = activePrTask(prFor(ref), store.tasks, kind);
  if (t) {
    openTask(t.id);
    setTab('transcript');
    return t;
  }
  return startPrTask(ref, kind);
}

/**
 * `space w`: open the PR's unfinished session (review or work), else start a session on the PR
 * head with no first message and put the cursor in the composer.
 */
export async function workOnPr(ref: PrRef) {
  const open = anyActivePrTask(prFor(ref), store.tasks);
  if (open) {
    openTask(open.id);
    setTab('transcript');
    return open;
  }
  const t = await guard(api.prTask(ref, { kind: 'work', blank: true }));
  if (t) {
    store.tasks[t.id] = t;
    const k = prKey(ref);
    const cur = store.prs[k];
    if (cur) store.prs[k] = withTask(cur, t.id);
    toast('PR session started; type your first message');
    openTask(t.id);
    setTab('transcript');
    ui.focus = 'pane';
    ui.mobilePane = true;
    // The task's composer mounts after this: ask for it by task, not with the tick it would read as already seen.
    ui.composerFocusFor = t.id;
  }
  return t;
}

export async function startPrTask(ref: PrRef, kind: 'review' | 'work', prompt?: string) {
  const t = await guard(api.prTask(ref, { kind, prompt: prompt || undefined }));
  if (t) {
    store.tasks[t.id] = t;
    // Link it to the PR now; the `pr_updated` event only confirms.
    const k = prKey(ref);
    const cur = store.prs[k];
    if (cur) store.prs[k] = withTask(cur, t.id);
    toast(`${kind === 'review' ? 'Review' : 'Work'} task started`);
    openTask(t.id);
    setTab('transcript');
  }
  return t;
}

// ---------- M3: snooze ----------
export function snoozeTarget(): NonNullable<typeof ui.snooze.target> | null {
  if (ui.focus === 'list') {
    const it = cursorItem();
    if (it?.pr) return { kind: 'pr', ref: refOf(it.pr) };
    if (it?.taskId) return { kind: 'task', id: it.taskId };
    return null;
  }
  if (ui.prRef) return { kind: 'pr', ref: ui.prRef };
  if (ui.taskId) return { kind: 'task', id: ui.taskId };
  return null;
}

export function openSnoozePicker() {
  const target = snoozeTarget();
  if (!target) return toast('Nothing to snooze here');
  ui.snooze = { open: true, target };
}

export async function snooze(target: NonNullable<typeof ui.snooze.target>, body: SnoozeBody | null) {
  if (target.kind === 'pr') {
    const r = await guard(body ? api.prSnooze(target.ref, body) : api.prUnsnooze(target.ref));
    if (r) store.prs[prKey(r)] = r;
  } else {
    const r = await guard(body ? api.snoozeTask(target.id, body) : api.unsnoozeTask(target.id));
    if (r) store.tasks[r.id] = r;
  }
  toast(body ? 'Snoozed' : 'Snooze cleared');
  void refetchInbox();
}

/** Snooze the focused PR/task with one of the picker's presets, without opening the picker. */
export async function snoozeNow(id: 'hour' | 'tonight' | 'tomorrow' | 'week' | 'activity') {
  const target = snoozeTarget();
  const preset = snoozePresets(new Date()).find((p) => p.id === id);
  if (!target || !preset) return toast('Nothing to snooze here');
  await snooze(target, preset.body);
}
export const snoozeClear = (target: NonNullable<typeof ui.snooze.target>) => snooze(target, null);

// ---------- M3: people ----------
const TEAMS_TTL_MS = 10 * 60_000;
let teamsAt = 0;
/** Load my teams for the people palette; at most every 10 minutes (the daemon refreshes hourly). */
export async function ensureTeams(now = Date.now()) {
  if (teamsAt && now - teamsAt < TEAMS_TTL_MS) return;
  teamsAt = now;
  try {
    store.teams = await api.teams();
  } catch {
    teamsAt = 0; // retry on the next open
  }
}

export const tagsOf = (login: string): PersonTag[] =>
  store.people.find((p) => p.login === login.toLowerCase())?.tags ?? [];

export async function setTags(login: string, tags: PersonTag[]) {
  const p = await guard(api.setPerson(login, tags));
  if (p) {
    store.people = store.people.filter((x) => x.login !== p.login);
    if (p.tags.length) store.people = [...store.people, p].sort((a, b) => (a.login < b.login ? -1 : 1));
  }
  return p;
}

export async function toggleTag(login: string, tag: PersonTag) {
  const cur = tagsOf(login);
  const on = cur.includes(tag);
  let next = cur.filter((t) => t !== tag);
  if (!on) {
    next.push(tag);
    // watch and mute are opposites.
    if (tag === 'watch') next = next.filter((t) => t !== 'mute');
    if (tag === 'mute') next = next.filter((t) => t !== 'watch');
  }
  const p = await setTags(login, next);
  if (p) toast(`${on ? 'Removed' : 'Added'} ${tag} ${on ? 'from' : 'for'} @${login}`);
}

/** Author the `*` / `m` keys act on: the list cursor's PR author, or the open PR's. */
export function focusedAuthor(): string | null {
  if (ui.focus === 'list') {
    const it = cursorItem();
    return it?.inbox?.author ?? it?.prView?.author ?? null;
  }
  if (ui.prRef) return prFor(ui.prRef)?.author ?? null;
  return null;
}

// ---------- M3: forge ----------
export async function pollNow() {
  const r = await guard(api.forgePoll());
  if (r) {
    store.forge = r;
    // PRs that dropped out of the searches are deleted server-side; resync the list.
    const prs = await api.listPrs({ state: 'all' }).catch(() => null);
    if (prs) store.prs = Object.fromEntries(prs.map((p) => [prKey(p), p]));
    toast(r.length ? 'Synced with the forge' : 'No forges configured');
  }
}

export function openTask(id: string, opts: { focusPane?: boolean } = {}) {
  navigate({ kind: 'task', id }, opts);
}

// ---------- usage: subscription limits + cost ----------
let usageTimer: ReturnType<typeof setTimeout> | undefined;
/** Refetch `GET /api/usage` soon (limits arrive on every turn; the cost totals follow). */
function scheduleUsage() {
  clearTimeout(usageTimer);
  usageTimer = setTimeout(() => void api.usage().then((u) => (store.usage = u)).catch(() => {}), 2000);
}

// ---------- M4: rules ----------
export const openRules = () => navigate({ kind: 'rules' });

let rulesTimer: ReturnType<typeof setTimeout> | undefined;
export async function refetchRules(now = false) {
  if (!now) {
    clearTimeout(rulesTimer);
    rulesTimer = setTimeout(() => void refetchRules(true), 200);
    return;
  }
  try {
    const [rules, firings] = await Promise.all([api.listRules(), api.ruleFirings({ limit: 50 })]);
    store.rules = rules;
    store.firings = firings;
  } catch { /* surfaced elsewhere */ }
}

export async function reloadRules() {
  const r = await guard(api.reloadRules());
  if (r) {
    store.rules = r.rules;
    toast(r.error ? `Reload failed, keeping previous rules: ${r.error}` : `Reloaded ${r.rule_count} rule${r.rule_count === 1 ? '' : 's'}`, r.error ? 'error' : 'info');
    void refetchRules(true);
  }
}

export async function reloadConfig() {
  const r = await guard(api.reloadConfig());
  if (r) {
    toast(r.restart_required.length ? `Config reloaded; restart needed for: ${r.restart_required.join(', ')}` : 'Config reloaded');
    void refetchRules(true);
  }
}

export async function toggleRule(name: string) {
  const cur = store.rules.find((r) => r.name === name);
  if (!cur) return;
  const r = await guard(api.setRuleEnabled(name, !cur.enabled));
  if (r) {
    store.rules = store.rules.map((x) => (x.name === name ? r : x));
    toast(`${r.enabled ? 'Enabled' : 'Disabled'} "${name}"`);
  }
}

/** The Terminal tab: not for a mobile client (the daemon refuses it), nor for a finished task (it has no worktree). */
export function terminalAllowed(): boolean {
  const t = ui.taskId ? store.tasks[ui.taskId] : undefined;
  return ui.whoami.scope !== 'mobile' && !!t && !t.done_at && !t.archived_at;
}

export function setTab(t: Tab) {
  if (!ui.taskId) return;
  const next = asTab(t);
  if (next === ui.tab && !ui.agent) return;
  if (next === 'pr' && !prForTask(ui.taskId)) return; // no linked PR, no PR tab
  if (next === 'terminal' && !terminalAllowed()) return;
  ui.tab = next;
  ui.agent = null;
  writeHash(currentRoute()); // a history entry: Back returns to the previous tab
}

export function toggleLayout() {
  ui.layout = ui.layout === 'split' ? 'unified' : 'split';
  lsSet('orochi.diffLayout', ui.layout);
}

export async function decide(permissionId: string, decision: Decision) {
  const p = store.permissions[permissionId];
  if (p && isQuestionTool(p.tool)) {
    if (decision === 'allow') {
      // A question is answered, not approved: bring its card into view instead.
      const card = () => document.querySelector<HTMLElement>(`[data-question="${permissionId}"]`);
      if (!card()) await transcriptCtl.showAll?.();
      const el = card();
      el?.scrollIntoView({ block: 'center' });
      el?.focus();
      toast('Pick an answer, then Answer');
      return;
    }
    const r = await guard(api.decidePermission(permissionId, { decision: 'deny', message: 'The user skipped the question.' }));
    if (r) toast('Skipped the question');
    return;
  }
  const r = await guard(api.decidePermission(permissionId, { decision }));
  if (r && p) toast(`${decision === 'allow' ? 'Approved' : 'Denied'} ${p.tool}`);
}

/** Answer an AskUserQuestion prompt (answers keyed by question text). */
export async function answerQuestion(permissionId: string, answers: Record<string, string>) {
  const r = await guard(api.decidePermission(permissionId, { decision: 'allow', answers }));
  if (r) toast('Answered');
  return !!r;
}

/** Upload one file for a message; null (with an error toast) when it fails. */
/** A file for a task about to be created (`createTask`'s `attachments`). */
export async function uploadNewAttachment(file: Blob, name?: string): Promise<AttachmentRef | null> {
  return (await guard(api.uploadNewAttachment(file, name))) ?? null;
}

export async function uploadAttachment(taskId: string, file: Blob, name?: string): Promise<AttachmentRef | null> {
  return (await guard(api.uploadAttachment(taskId, file, name))) ?? null;
}

/** `attachments` are refs from `uploadAttachment`; the text may be empty when there is at least one.
 *  `pasted`: where large pastes are in `text` (code points), kept so the transcript can fold them. */
export async function sendMessage(
  taskId: string,
  text: string,
  steer = false,
  attachments: AttachmentRef[] = [],
  pasted: TextSpan[] = [],
  atReset = false,
): Promise<boolean> {
  const { text: t, spans } = trimWithSpans(text, pasted);
  if (!t && !attachments.length) return false;
  const r = await guard(api.sendMessage(taskId, t, steer, attachments.map((a) => a.id), spans, atReset));
  if (r) {
    const list = store.transcripts[taskId];
    if (list) addEntryIfAbsent(list, r.entry);
  }
  return !!r;
}

const completionCache: Record<string, { at: number; value: Completions }> = {};

/**
 * Skill / slash-command names for the message box. Cached per task; a list that came from a scan
 * (no session yet) is refreshed sooner because the real one appears once the session starts.
 */
export function completionsFor(taskId: string): Promise<Completions | null> {
  return cachedCompletions(`task:${taskId}`, () => api.completions(taskId));
}

/** Same for the New task dialog: a repo's names, or the user's own when no repo is picked. */
export function completionsForRepo(repoId: string | null): Promise<Completions | null> {
  return cachedCompletions(repoId ? `repo:${repoId}` : 'global', () => api.repoCompletions(repoId));
}

async function cachedCompletions(key: string, fetch: () => Promise<Completions>): Promise<Completions | null> {
  const c = completionCache[key];
  const ttl = c?.value.source === 'session' ? 5 * 60_000 : 10_000;
  if (c && Date.now() - c.at < ttl) return c.value;
  try {
    const value = await fetch();
    completionCache[key] = { at: Date.now(), value };
    return value;
  } catch {
    return c?.value ?? null;
  }
}

/** Interrupt the agent. Queued messages it had not read come back into the message box. */
/**
 * Interrupt the agent. Only text it does not have comes back. From the keyboard (esc, ctrl-c)
 * the messages still queued behind the turn return to the box; with none queued, a last prompt
 * the agent has not answered or acted on is taken back too (the daemon rewinds the conversation
 * to before it). With `keepQueued` (the Interrupt buttons: "stop and read this") queued messages
 * stay and are delivered as the next turn, and nothing is taken back.
 */
export async function interrupt(taskId: string, opts: { keepQueued?: boolean } = {}) {
  const keep = !!opts.keepQueued;
  const r = await guard(api.interrupt(taskId, keep ? { keep_queued: true } : { snap_back: true }));
  if (!r) return;
  const n = r.restored?.length ?? 0;
  const texts = [...(r.restored ?? []).map((m) => m.text), ...(r.snapped ? [r.snapped.text] : [])];
  if (texts.length) restoreToComposer(taskId, texts);
  const held = keep && queuedOf(store.transcripts[taskId]).length > 0;
  toast(
    n
      ? `Interrupted; ${n === 1 ? 'your queued message is' : `${n} queued messages are`} back in the message box`
      : r.snapped
        ? 'Interrupted · your message is back in the box (the agent no longer has it)'
        : held
          ? 'Interrupted · sending your queued message next'
          : 'Interrupted',
  );
}

/** Store an entry a request returned, if the task is held (else opening it fetches the entry). */
function putEntry(taskId: string, e: TranscriptEntry) {
  const list = store.transcripts[taskId];
  if (list) upsertEntry(list, e);
}

/** Run a `!` command in the task's worktree. Errors (no worktree yet, ...) become a toast. */
export async function runShell(taskId: string, command: string): Promise<boolean> {
  try {
    const r = await api.runShell(taskId, command);
    putEntry(taskId, r.entry);
    return true;
  } catch (e) {
    toast(`Shell command not run: ${errMsg(e)}`, 'error');
    return false;
  }
}

/** Stop a running `!` command. */
export async function killShell(taskId: string, runId: string): Promise<void> {
  const r = await guard(api.killShell(taskId, runId));
  if (r) {
    putEntry(taskId, r.entry);
  }
}

/** "Send to agent": attach a finished shell run to the task's message box (it is sent with the next message). */
export function sendShellToComposer(taskId: string, run: ShellRunEntry) {
  ui.composerInsert = { taskId, text: shellSendText(run), tick: ui.composerInsert.tick + 1 };
  ui.composerFocusFor = taskId;
}

/** Stop one running subagent / background job (no confirmation; errors become a toast). */
export async function stopActivity(taskId: string, subworkId: string): Promise<boolean> {
  try {
    await api.stopActivity(taskId, subworkId);
    return true;
  } catch (e) {
    const gone = e instanceof ApiError && e.status === 404;
    const cannot = e instanceof ApiError && e.status === 409;
    toast(gone ? 'Already finished' : cannot ? `Cannot stop it: ${errMsg(e)}` : errMsg(e), gone ? 'info' : 'error');
    return false;
  }
}

/**
 * Move a foreground command / subagent of the running turn to the background (Ctrl+B in claude): one call by its
 * tool_use id, or all of them. The agent goes on and is told when it ends. Errors become a toast.
 */
export async function backgroundTask(taskId: string, toolUseId?: string): Promise<boolean> {
  try {
    await api.background(taskId, toolUseId);
    if (!toolUseId) toast('Moved to the background');
    return true;
  } catch (e) {
    const status = e instanceof ApiError ? e.status : 0;
    if (status === 404 && toolUseId) toast('It is not running in the foreground (finished, or still waiting to start)', 'info');
    else if (status === 409) toast(`Nothing moved to the background: ${errMsg(e)}`, 'info');
    else toast(errMsg(e), 'error');
    return false;
  }
}

/** Stop every running background job of the task. */
export async function stopBackground(taskId: string) {
  const jobs = runningBackgroundWork(store.tasks[taskId]?.activity);
  if (!jobs.length) {
    toast('No background jobs running');
    return;
  }
  let n = 0;
  for (const w of jobs) if (await stopActivity(taskId, w.id)) n++;
  if (n) toast(`Stopping ${n} background job${n === 1 ? '' : 's'}`);
}

/** "Steer now" for one queued message: the agent gets it at its next tool call. */
export async function steerQueuedMessage(taskId: string, seq: number): Promise<boolean> {
  try {
    const r = await api.steerQueuedMessage(taskId, seq);
    const list = store.transcripts[taskId];
    if (list) upsertReplyEntry(list, r.entry);
    return true;
  } catch (e) {
    const late = e instanceof ApiError && e.status === 409;
    toast(late ? 'Too late: the message is no longer queued' : errMsg(e), late ? 'info' : 'error');
    return false;
  }
}

/** Steer every queued message of the task, in order. */
export async function steerAllQueued(taskId: string) {
  // Messages scheduled for the usage reset stay scheduled; each has its own "send now".
  for (const q of queuedOf(store.transcripts[taskId]).filter((q) => !q.deliver_at)) {
    if (!(await steerQueuedMessage(taskId, q.seq))) break;
  }
}

/** Take back one queued message into the message box (it was not delivered yet). */
export async function withdrawMessage(taskId: string, seq: number): Promise<boolean> {
  try {
    const r = await api.withdrawMessage(taskId, seq);
    restoreToComposer(taskId, r.restored.map((m) => m.text));
    return true;
  } catch (e) {
    toast(e instanceof ApiError && e.status === 409 ? 'Too late: the agent already has that message' : errMsg(e), e instanceof ApiError && e.status === 409 ? 'info' : 'error');
    return false;
  }
}

async function refetchTurns(taskId: string) {
  try {
    store.turns[taskId] = await api.turns(taskId);
  } catch {
    /* the next load refreshes them */
  }
}

const RESTORE_LABEL: Record<RewindRestore, string> = {
  both: 'Rewound the conversation and the files',
  conversation: 'Rewound the conversation (files kept)',
  code: 'Restored the files (the conversation goes on)',
};

/**
 * Go back to before user message `seq` of the task. A conversation rewind puts the message back into the box, to edit
 * and send again; the rewound part stays in the transcript, collapsed.
 */
export async function rewindTask(taskId: string, seq: number, restore: RewindRestore = 'both'): Promise<boolean> {
  if (ui.whoami.scope === 'mobile') {
    // The daemon refuses to restore files for a mobile client: rewind the conversation only.
    if (restore === 'code') {
      toast('Restoring files is not allowed from a mobile client: do it on the host', 'error');
      return false;
    }
    restore = 'conversation';
  }
  try {
    const r = await api.rewind(taskId, seq, restore);
    putEntry(taskId, r.entry);
    void refetchTurns(taskId);
    if (r.restored) restoreToComposer(taskId, [r.restored.text]);
    const files = restore === 'both' && !r.code ? ' (no snapshot of the files to restore)' : '';
    toast(`${RESTORE_LABEL[restore]}${files}${r.restored ? '; the message is back in the box' : ''}`);
    return true;
  } catch (e) {
    toast(e instanceof ApiError && e.status === 409 ? `Not now: ${errMsg(e)}` : errMsg(e), 'error');
    return false;
  }
}

/** Fork the task (from before user message `seq`, else from now) into a new task, and open it. */
export async function forkTask(taskId: string, seq?: number): Promise<boolean> {
  const r = await guard(api.fork(taskId, seq));
  if (!r) return false;
  store.tasks[r.task.id] = r.task;
  // The new task's box starts with the message forked before (its composer reads the draft when it mounts).
  if (r.restored?.text) lsSet(`orochi.draft.${r.task.id}`, r.restored.text);
  openTask(r.task.id, { focusPane: true });
  ui.composerFocusFor = r.task.id;
  toast(r.restored ? 'Forked into a new task; edit the message and send it' : 'Forked into a new task');
  return true;
}

/** Ask the composer of `taskId` to append these texts (blank-line separated, caret at the end). */
export function restoreToComposer(taskId: string, texts: string[]) {
  ui.restore = { taskId, texts, tick: ui.restore.tick + 1 };
}

/** Tasks whose archive request is in flight (stopping the agent and resetting the worktree takes a moment). */
export const finishing = $state<Record<string, boolean>>({});

/** Hide an archived task from the lists (and close its pane) once the archive has landed. */
function hideTask(taskId: string) {
  const prev = store.tasks[taskId];
  if (prev && !prev.archived_at) store.tasks[taskId] = { ...prev, archived_at: new Date().toISOString() };
  if (ui.taskId === taskId) closePane();
}

/** Tasks grouped under `taskId` (at any depth) that are not archived, as far as the store knows. */
export function liveDescendants(taskId: string): TaskView[] {
  const out: TaskView[] = [];
  const seen = new Set([taskId]);
  const all = Object.values(store.tasks);
  for (let i = -1; i < out.length; i++) {
    const id = i < 0 ? taskId : out[i].id;
    for (const t of all) {
      if (t.parent_id === id && !t.archived_at && !seen.has(t.id)) {
        seen.add(t.id);
        out.push(t);
      }
    }
  }
  return out;
}

/**
 * Archive a task. When tasks are grouped under it and `children` is not given, asks first
 * whether to archive them too.
 */
export async function archiveTask(taskId: string, force = false, children?: boolean, branch?: BranchChoice, killTerminal = false, allowFollowUps = false) {
  if ((store.tasks[taskId]?.archived_at && !force) || finishing[taskId]) return;
  const kids = liveDescendants(taskId);
  if (children === undefined && kids.length) {
    ui.archiveGroup = { taskId, title: store.tasks[taskId]?.title ?? taskId, count: kids.length };
    return;
  }
  const all = children ? [taskId, ...kids.map((t) => t.id)] : [taskId];
  // The rows stay listed (marked as archiving) until the server answers: it may ask first
  // (unmerged branch, unsaved work), and the prompt is about tasks the user can still see.
  all.forEach((id) => (finishing[id] = true));
  try {
    const r = await api.archiveTask(taskId, force, !!children, branch, killTerminal, allowFollowUps);
    store.tasks[r.id] = r;
    all.forEach(hideTask);
    // The notice waits for the archive to land: a confirm or branch prompt the server asks
    // for instead must not sit under it. Undo unarchives (a swipe is easy to make by accident).
    const undoAction = {
      label: 'Undo',
      run: () => all.forEach((id) => { if (store.tasks[id]?.archived_at) void unarchiveTask(id); }),
    };
    const what = all.length > 1 ? `${all.length} tasks archived` : 'Task archived';
    toast(force ? `${what} (forced)` : `${what} (unarchive from the Archived list)`, 'info', { action: undoAction });
  } catch (e) {
    const title = store.tasks[taskId]?.title ?? taskId;
    if (e instanceof ApiError && e.code === 'branch_unmerged') {
      ui.branchPrompt = { taskId, title, message: e.message, children: !!children, force, killTerminal, allowFollowUps };
    } else if (e instanceof ApiError && e.code === 'open_follow_ups') {
      ui.confirm = { taskId, title, message: e.message, children: !!children, branch, followUps: true, force, killTerminal };
    } else if (e instanceof ApiError && e.code === 'terminal_busy') {
      ui.confirm = { taskId, title, message: e.message, children: !!children, branch, terminal: true, force, allowFollowUps };
    } else if (e instanceof ApiError && e.status === 409 && ui.whoami.scope === 'mobile') {
      // Forcing the archive is not allowed from a mobile client.
      toast(`Archive failed (a forced archive needs the host): ${errMsg(e)}`, 'error');
    } else if (e instanceof ApiError && e.status === 409) {
      ui.confirm = { taskId, title, message: e.message, children: !!children, branch, killTerminal, allowFollowUps };
    } else toast(`Archive failed: ${errMsg(e)}`, 'error');
  } finally {
    all.forEach((id) => delete finishing[id]);
  }
}

export async function confirmForceArchive() {
  const c = ui.confirm;
  ui.confirm = null;
  if (!c) return;
  const allow = c.allowFollowUps ?? false;
  if (c.followUps) await archiveTask(c.taskId, c.force ?? false, c.children ?? false, c.branch, c.killTerminal ?? false, true);
  else if (c.terminal) await archiveTask(c.taskId, c.force ?? false, c.children ?? false, c.branch, true, allow);
  else await archiveTask(c.taskId, true, c.children ?? false, c.branch, c.killTerminal ?? false, allow);
}
export const cancelConfirm = () => (ui.confirm = null);

/** Answer the "branch not merged: delete or keep it?" prompt (`null` = cancel). */
export async function answerBranchPrompt(branch: BranchChoice | null) {
  const p = ui.branchPrompt;
  ui.branchPrompt = null;
  if (p && branch) await archiveTask(p.taskId, p.force, p.children, branch, p.killTerminal ?? false, p.allowFollowUps ?? false);
}

/** Answer the "archive the tasks under it too?" prompt (`null` = cancel). */
export async function answerArchiveGroup(children: boolean | null) {
  const g = ui.archiveGroup;
  ui.archiveGroup = null;
  if (g && children !== null) await archiveTask(g.taskId, false, children);
}

/** Group a task under another (`null` = top level). */
export async function setTaskParent(taskId: string, parentId: string | null) {
  const t = await guard(api.updateTaskSettings(taskId, { parent_id: parentId }));
  if (t) {
    store.tasks[t.id] = t;
    const p = parentId ? store.tasks[parentId] : null;
    toast(p ? `Grouped under “${p.title}”` : 'Moved to the top level');
  }
  return t;
}

export async function loadOptions() {
  try {
    ui.options = await api.options();
  } catch {
    /* older daemon: keep the fallback */
  }
}

export function openSettingsPicker(field: SettingField, taskId: string | null = ui.taskId) {
  const t = taskId ? store.tasks[taskId] : null;
  if (!t || t.done_at) return toast('Open an active task first');
  ui.picker = { open: true, field, taskId: t.id };
}

export async function setTaskSetting(taskId: string, field: SettingField, value: string | null) {
  const t = await guard(api.updateTaskSettings(taskId, patchBody(field, value)));
  if (t) {
    store.tasks[t.id] = t;
    toast('Applies from the next turn');
  }
  return t;
}

/** Turn continuing after a usage limit on or off for a task (applies at once; not a claude flag). */
export async function setAutoResume(taskId: string, on: boolean) {
  const t = await guard(api.updateTaskSettings(taskId, { auto_resume: on }));
  if (t) {
    store.tasks[t.id] = t;
    toast(on ? 'Continues by itself after a usage limit resets' : 'Stays stopped after a usage limit');
  }
  return t;
}

// ---------- archive / delete ----------
/** The task archive / delete act on: list cursor, else the open task. */
export function targetTaskId(): string | null {
  return (ui.focus === 'list' ? cursorItem()?.taskId : null) ?? ui.taskId ?? null;
}
export const targetTask = (): TaskView | null => {
  const id = targetTaskId();
  return id ? (store.tasks[id] ?? null) : null;
};

/** Rename: open the inline title editor for the target task (opening the task first if needed). */
export function startRename() {
  const t = targetTask();
  if (!t) return toast('No task to rename');
  if (ui.taskId !== t.id) navigate({ kind: 'task', id: t.id });
  ui.focus = 'pane';
  ui.mobilePane = true;
  ui.renaming = t.id;
}
export const cancelRename = () => (ui.renaming = null);

/** Optimistic rename: the title changes at once and is rolled back (with a toast) if the daemon refuses. */
export async function renameTask(id: string, raw: string): Promise<boolean> {
  const t = store.tasks[id];
  const c = cleanTitle(raw);
  if (!t) return false;
  if (!c.ok) {
    toast(c.error, 'error');
    return false;
  }
  if (c.title === t.title) return true;
  const prev = t.title;
  t.title = c.title;
  try {
    const r = await api.updateTaskSettings(id, { title: c.title });
    store.tasks[r.id] = r;
    return true;
  } catch (e) {
    const cur = store.tasks[id];
    if (cur && cur.title === c.title) cur.title = prev;
    toast(`Could not rename: ${errMsg(e)}`, 'error');
    return false;
  }
}

export async function unarchiveTask(id: string) {
  const r = await guard(api.unarchiveTask(id));
  if (r) {
    store.tasks[r.id] = r;
    toast('Task restored; message it to continue');
  }
}

/** Unarchive a task picked from the palette and open it (it left the list when archived). */
export async function unarchiveAndOpen(id: string) {
  await unarchiveTask(id);
  if (store.tasks[id] && !store.tasks[id].archived_at) openTask(id);
}

/** Free disk space: dry run of the worktree prune, then a confirm listing what goes (or a toast when nothing would). */
export async function requestPruneWorktrees() {
  const summary = await guard(api.pruneWorktrees(true));
  if (!summary) return;
  if (!summary.repos.length) return toast('No unused worktrees to remove');
  ui.confirmPrune = { summary, busy: false };
}
export async function confirmPruneWorktrees() {
  const c = ui.confirmPrune;
  if (!c || c.busy) return;
  c.busy = true;
  const r = await guard(api.pruneWorktrees(false));
  ui.confirmPrune = null;
  if (!r) return;
  const n = r.repos.reduce((a, x) => a + x.slots.length, 0);
  toast(`Removed ${n} unused worktree${n === 1 ? '' : 's'}, freeing ${formatBytes(r.bytes)}`);
  store.repos = withoutRemoved(await api.listRepos());
}
export const cancelPrune = () => (ui.confirmPrune = null);

/** First step of delete: dry run, then the confirm dialog shows exactly what will go. */
export async function requestDelete(id: string) {
  if (ui.whoami.scope === 'mobile') return toast('Deleting a task is not allowed from a mobile client: do it on the host', 'error');
  const why = notDoneReason(store.tasks[id], 'delete');
  if (why) return toast(why, 'error');
  const summary = await guard(api.deleteTask(id, true));
  if (summary) ui.confirmDelete = { summary, busy: false };
}

export async function confirmDeleteTask() {
  const c = ui.confirmDelete;
  if (!c || c.busy) return;
  c.busy = true;
  const r = await guard(api.deleteTask(c.summary.task_id, false));
  ui.confirmDelete = null;
  if (!r) return;
  delete store.tasks[r.task_id];
  if (ui.taskId === r.task_id) closePane();
  toast(r.branch.action === 'kept' ? `Task deleted; kept branch ${r.branch.name} (${r.branch.reason})` : 'Task deleted');
}
export const cancelDelete = () => (ui.confirmDelete = null);

export async function createTask(
  repoId: string, prompt: string, title?: string,
  settings: Partial<Record<SettingField, string>> = {},
  attachments: string[] = [],
) {
  const t = await guard(api.createTask({ repo_id: repoId, prompt, title: title || undefined, kind: 'work', ...settings, ...(attachments.length ? { attachments } : {}) }));
  if (t) {
    store.tasks[t.id] = t;
    setListMode('tasks');
    openTask(t.id);
    setTab('transcript');
  }
  return t;
}

/** Register a repo; the daemon clones it in the background (`Repo.clone`) and says when it is ready. */
export async function addRepo(url: string) {
  const r = await guard(api.addRepo(url));
  if (r) {
    upsertRepo(r.repo);
    if (r.repo.clone?.state === 'cloning') toast(`Cloning ${repoLabel(r.repo)} in the background`);
    else toast(`Added ${repoLabel(r.repo)}`);
  }
  return r?.repo;
}
function upsertRepo(repo: Repo) {
  const i = store.repos.findIndex((x) => x.id === repo.id);
  if (i >= 0) store.repos[i] = repo;
  else store.repos.push(repo);
}
/** A failed or partly failed change to a repo: stays until dismissed, since it may name paths to act on. */
const repoError = (text: string) => toast(text, 'error', { sticky: true });
/** Unregister a repo (`DELETE /api/repos/:id`). Resolves `'needs_force'` (with the daemon's
 * message) when only archived tasks stand in the way, so the caller can ask again. */
export async function removeRepo(
  id: string,
  opts: { force?: boolean; delete_files?: boolean } = {},
): Promise<{ ok: true } | { ok: false; needsForce?: string }> {
  const r = store.repos.find((x) => x.id === id);
  try {
    await api.deleteRepo(id, opts);
  } catch (e) {
    if (e instanceof ApiError && e.status === 409 && !opts.force && /archived task/.test(e.message)) {
      return { ok: false, needsForce: e.message };
    }
    repoError(errMsg(e));
    return { ok: false };
  }
  removedRepos.add(id);
  store.repos = store.repos.filter((x) => x.id !== id);
  toast(`Removed ${r ? repoLabel(r) : 'repo'}${opts.delete_files ? ' and deleted its files' : ''}`);
  return { ok: true };
}
/** Point a repo at its remote's new URL (`POST /api/repos/:id/rename`). */
export async function renameRepo(id: string, url: string): Promise<Repo | null> {
  try {
    const r = await api.renameRepo(id, url);
    upsertRepo(r);
    toast(`Now ${repoLabel(r)}`);
    return r;
  } catch (e) {
    repoError(errMsg(e));
    return null;
  }
}
/** Where `repos_layout` would put the repo (`POST /api/repos/:id/move` dry run); `null` on error. */
export async function planRepoMove(id: string): Promise<string | null> {
  try {
    return (await api.moveRepo(id, { dry_run: true })).to;
  } catch {
    return null;
  }
}
/** Move a repo's clone (`POST /api/repos/:id/move`). True when it moved or already was there. */
export async function moveRepo(id: string, path: string): Promise<boolean> {
  try {
    const r = await api.moveRepo(id, { path });
    upsertRepo(r.repo);
    const name = repoLabel(r.repo);
    toast(r.moved ? `Moved ${name} to ${r.to}` : `${name} is already at ${r.to}`);
    for (const w of r.warnings) repoError(w);
    return true;
  } catch (e) {
    repoError(errMsg(e));
    return false;
  }
}
function onRepoReady(repo: Repo) {
  // Long enough to notice after a slow clone, but it goes away on its own.
  toast(`${repoLabel(repo)} is cloned and ready`, 'info', { ms: 15000, action: { label: 'New task', run: () => startNewTask(repo.id) } });
}
function onRepoFailed(repo: Repo) {
  toast(`Cloning ${repoLabel(repo)} failed: ${repo.clone?.error ?? 'unknown error'}`, 'error', {
    sticky: true, action: { label: 'Retry', run: () => void addRepo(repo.remote_url) },
  });
}

export const openRepos = () => navigate({ kind: 'repos' });
export const openForge = () => navigate({ kind: 'forge' });
/** Reload the repo list (the Repos page does this on open; live updates come over the socket). */
export async function refreshRepos() {
  try {
    store.repos = withoutRemoved(await api.listRepos());
  } catch { /* the next event or refetch catches up */ }
}

export async function discoverRepos() {
  const r = await guard(api.discoverRepos());
  if (r) {
    toast(`Imported ${r.imported.length}, already known ${r.already_known}`);
    store.repos = withoutRemoved(await api.listRepos());
  }
}

// ---------- M2: line comments ----------
export const commentsFor = (taskId: string): Comment[] => store.comments[taskId] ?? [];
/** Comments being created to be sent at once (keyed by `sendNowKey`): the server announces them as pending
 * (`comment_created`) before the create call returns and they are sent, so they are not "pending" here. */
const sendingNow = $state<Record<string, number>>({});
const sendNowKey = (taskId: string, a: CommentAnchor | null, body: string, item?: string | null) =>
  item ? `${taskId}\0r:${item}\0${body}` : `${taskId}\0${a?.path}\0${a?.side}\0${a?.start_line}\0${a?.end_line}\0${body}`;
/** A comment's status as shown: one being sent right as it is created already reads as sent. */
export const shownStatus = (c: Comment): Comment['status'] =>
  c.status === 'pending' && sendingNow[sendNowKey(c.task_id, c.anchor, c.body, c.report_item)] ? 'sent' : c.status;
/** Pending comments of the task: on diff lines and on report items (they go out together). */
export const pendingComments = (taskId: string): Comment[] => commentsFor(taskId).filter((c) => shownStatus(c) === 'pending');
/** The comments on one report item, oldest first. */
export const reportComments = (taskId: string, itemId: string): Comment[] => commentsFor(taskId).filter((c) => c.report_item === itemId);
export const findComment = (id: string | null): Comment | undefined =>
  id && ui.taskId ? commentsFor(ui.taskId).find((c) => c.id === id) : undefined;

function putComment(c: Comment) {
  const list = (store.comments[c.task_id] ??= []);
  const i = list.findIndex((x) => x.id === c.id);
  if (i >= 0) list[i] = c;
  else list.push(c);
}

/** Id of the comment card holding DOM focus (scope `comment`). */
export function focusedCommentId(): string | null {
  const el = typeof document === 'undefined' ? null : (document.activeElement as HTMLElement | null);
  return el?.closest?.<HTMLElement>('[data-comment]')?.dataset.comment ?? null;
}

/**
 * Save the open comment editor. A new comment or reply is sent to the agent right away (composed steer, queued
 * while the agent is running); `batch: true` keeps it pending for the tray instead. Edits just save.
 */
export async function saveEditor(opts: { batch?: boolean } = {}): Promise<boolean> {
  const ed = diffSel.editor;
  const taskId = ui.taskId;
  if (!ed || !taskId) return false;
  const body = ed.text.trim();
  if (!body) return false;
  if (ed.mode === 'edit' && ed.commentId) {
    const c = await guard(api.updateComment(taskId, ed.commentId, { body }));
    if (c) putComment(c);
    if (c) diffSel.editor = null;
    return !!c;
  }
  const item = ed.reportItem;
  if (!item && (!ed.anchor || !ed.quote)) return false;
  const key = opts.batch ? null : sendNowKey(taskId, ed.anchor ?? null, body, item);
  if (key) sendingNow[key] = (sendingNow[key] ?? 0) + 1;
  try {
    const target = item ? { report_item: item } : { anchor: ed.anchor!, quote: ed.quote! };
    const c = await guard(api.createComment(taskId, { ...target, body, reply_to: ed.replyTo ?? null }));
    if (!c) return false;
    diffSel.editor = null;
    diffSel.select = null;
    if (opts.batch) {
      putComment(c);
      toast(`Added to batch (${pendingComments(taskId).length} pending)`);
      return true;
    }
    // Shown as sent at once; if sending fails it becomes pending (rolled back) and the toast says so.
    return await sendComments(taskId, [c.id], undefined, c);
  } finally {
    if (key && !--sendingNow[key]) delete sendingNow[key];
  }
}

export function cancelEditor() {
  diffSel.editor = null;
}

export function editComment(c: Comment) {
  if (c.status !== 'pending') return toast('Only pending comments can be edited');
  diffSel.editor = { mode: 'edit', commentId: c.id, text: c.body };
}

export function replyToComment(c: Comment) {
  if (c.report_item) {
    diffSel.editor = { mode: 'reply', replyTo: c.id, reportItem: c.report_item, text: '' };
    if (ui.tab !== 'report') jumpToComment(c);
    return;
  }
  const v = diffCtl.viewOf?.() ?? { snapshot: 'live', latest: true };
  const r = displayRange(c, v) ?? { start: c.anchor.start_line, end: c.anchor.end_line };
  diffSel.editor = {
    mode: 'reply',
    replyTo: c.id,
    text: '',
    quote: c.quote,
    anchor: { ...c.anchor, start_line: r.start, end_line: r.end },
    endKey: `${c.anchor.path}:${c.anchor.side}:${r.end}`,
  };
}

export async function deleteComment(c: Comment) {
  if (c.status !== 'pending') return toast('Only pending comments can be deleted; resolve it instead');
  const r = await guard(api.deleteComment(c.task_id, c.id).then(() => true));
  if (r) {
    store.comments[c.task_id] = commentsFor(c.task_id).filter((x) => x.id !== c.id);
    toast('Comment deleted');
  }
}

/** Start a comment thread on a report item (the Report tab shows the editor under it). */
/** Open a report item (a `[r:<id>]` chip): the Report tab of its task, the item selected and open. */
export function openReportItem(taskId: string, itemId: string) {
  reportJump.item = itemId;
  reportJump.comment = null;
  if (ui.taskId === taskId) setTab('report');
  else navigate({ kind: 'task', id: taskId, tab: 'report' });
  ui.focus = 'pane';
}

export function commentOnReportItem(it: ReportItem) {
  diffSel.editor = { mode: 'new', reportItem: it.id, text: '' };
}

/** Add or remove the user's `emoji` reaction on a comment (optimistic; rolled back if the daemon refuses). */
export async function toggleCommentReaction(c: Comment, emoji: string) {
  const before = c.reactions ?? [];
  const next = toggleReaction(before, emoji);
  putComment({ ...c, reactions: next });
  try {
    putComment(await api.updateComment(c.task_id, c.id, { reactions: next }));
  } catch (e) {
    const cur = commentsFor(c.task_id).find((x) => x.id === c.id);
    if (cur) putComment({ ...cur, reactions: before });
    toast(errMsg(e), 'error');
  }
}

export async function setCommentStatus(c: Comment, status: 'resolved' | 'sent') {
  const r = await guard(api.updateComment(c.task_id, c.id, { status }));
  if (r) putComment(r);
}

/** Send pending comments (all, or `ids`) as ONE message. Returns true on success. */
/** `fresh`: a just-created comment, possibly not in the store yet; it shows as sent (pending if the send fails). */
export async function sendComments(taskId: string, ids?: string[], note?: string, fresh?: Comment): Promise<boolean> {
  const n = ids?.length ?? pendingComments(taskId).length;
  if (n === 0) {
    toast('No pending comments');
    return false;
  }
  // Optimistic: show the comments as sent at once; roll back to pending if the request fails.
  const sentIds = new Set(ids ?? pendingComments(taskId).map((c) => c.id));
  const before = commentsFor(taskId).filter((c) => sentIds.has(c.id)).map((c) => ({ ...c }));
  if (fresh && !before.some((c) => c.id === fresh.id)) before.push({ ...fresh });
  const stamp = new Date().toISOString();
  const turns = store.tasks[taskId]?.turn_count ?? 0;
  for (const c of before) putComment({ ...c, status: 'sent', sent_at: stamp, sent_in_turn: turns + 1 });
  let r;
  try {
    r = await api.sendComments(taskId, { comment_ids: ids, note: note?.trim() || undefined });
  } catch (e) {
    for (const c of before) putComment(c);
    toast(`Not sent, kept as pending: ${errMsg(e)}`, 'error');
    return false;
  }
  putEntry(taskId, r.entry);
  store.comments[taskId] = await api.listComments(taskId).catch(() => commentsFor(taskId));
  if (!ids || ids.length === n) ui.tray.note = '';
  toast(`Sent ${r.comment_ids.length} comment${r.comment_ids.length === 1 ? '' : 's'}${r.entry?.type === 'user_message' && r.entry.steered ? ' (sent mid-turn)' : r.queued ? ' (queued)' : ''}`);
  return true;
}

/** What `ctrl-enter` sends: every pending comment plus the tray note. */
export const sendPending = () => (ui.taskId ? sendComments(ui.taskId, undefined, ui.tray.note) : Promise.resolve(false));

/** Local preview of the message that Send would produce (same composer as the mock backend). */
export const previewMessage = (taskId: string, note: string) => composeMessage(pendingComments(taskId), note, store.tasks[taskId]?.base_commit);

/** The user went to / clicked a comment: unmark its file as viewed so the file expands around it. */
export function revealComment(c: Comment) {
  diffCtl.unviewFile?.(c.anchor.path);
}

/** Scroll to a comment in the diff, switching the diff view to its snapshot when needed; a comment on a
 * report item opens the Report tab at its item instead. */
export function jumpToComment(c: Comment) {
  if (c.report_item) {
    reportJump.item = c.report_item;
    reportJump.comment = c.id;
    setTab('report');
    ui.focus = 'pane';
    return;
  }
  setTab('diff');
  ui.focus = 'pane';
  const d = ui.diff;
  const showsTurn = d.mode === 'turn' && d.turn === c.anchor.turn;
  // A comment on the live tree is shown by the views that end at it (not the commits view: its old side differs).
  const live = d.mode === 'whole' || d.mode === 'unviewed' || (d.mode === 'range' && d.rangeTo === 0);
  if (!live && !showsTurn) {
    ui.diff = c.anchor.turn != null ? { mode: 'turn', turn: c.anchor.turn, rangeFrom: 0, rangeTo: 0 } : { mode: 'whole', turn: 1, rangeFrom: 0, rangeTo: 0 };
  }
  diffSel.jumpTo = c.id;
}

export function openPalette(scope: PaletteScope = 'all', query = '') {
  ui.palette = { open: true, scope, query };
}
export function startNewTask(repoId: string | null = null) {
  ui.newTask = { open: true, repoId, prompt: '', followUp: null };
}

// ---------- task report (docs/report.md) ----------
/** Handlers the Report tab registers while mounted; the `report.*` commands drive it. */
export type ReportAct = 'accept' | 'fix' | 'decline' | 'change' | 'comment' | 'task' | 'open' | 'undo';
export const reportCtl: {
  move?: (dir: 1 | -1) => void;
  toggle?: () => void;
  /** Answer / act on the selected item: `accept`, `fix`, `decline` (dismiss for a follow-up), `change`, `comment`, `task`, `open`, `undo`. */
  act?: (what: ReportAct) => void;
} = {};
export const reportFor = (taskId: string): ReportItem[] => store.report[taskId] ?? [];

function putReportItem(it: ReportItem) {
  const list = store.report[it.task_id];
  if (!list) return;
  const i = list.findIndex((x) => x.id === it.id);
  if (i >= 0) list[i] = it;
}

/** Pick (or with `null` clear) the response to an item; it waits, pending, until `sendReport`. */
export async function respondReport(it: ReportItem, choice: ReportChoice | null, note?: string): Promise<boolean> {
  const r = await guard(api.patchReportItem(it.task_id, it.id, { response: choice ? { choice, ...(note?.trim() ? { note: note.trim() } : {}) } : null }));
  if (r) putReportItem(r);
  return !!r;
}

export async function setFollowUpStatus(it: ReportItem, status: 'open' | 'done' | 'dismissed'): Promise<void> {
  const r = await guard(api.patchReportItem(it.task_id, it.id, { status }));
  if (r) putReportItem(r);
}

/** Send every pending response as one message to the agent. */
export async function sendReport(taskId: string): Promise<boolean> {
  const r = await guard(api.sendReport(taskId));
  if (!r) return false;
  const at = new Date().toISOString();
  for (const it of reportFor(taskId)) if (r.item_ids.includes(it.id) && it.response) putReportItem({ ...it, response: { ...it.response, sent_at: at } });
  toast(r.item_ids.length === 1 ? 'Response sent' : `${r.item_ids.length} responses sent`);
  return true;
}

/** Open the New Task dialog with a follow-up as its prompt; the follow-up is marked done once the task exists. */
export function startTaskFromFollowUp(it: ReportItem) {
  const t = store.tasks[it.task_id];
  const prompt = it.detail ? `${it.title}\n\n${it.detail}` : it.title;
  ui.newTask = { open: true, repoId: t?.repo_id ?? null, prompt, followUp: it.source ? null : { taskId: it.task_id, itemId: it.id } };
}

/** Show a ref's file in the Diff tab (once the diff has rendered it). */
export function openReportRef(path: string) {
  setTab('diff');
  let tries = 0;
  const go = () => {
    if (diffCtl.scrollToFile) diffCtl.scrollToFile(path);
    else if (++tries < 30) setTimeout(go, 100);
  };
  setTimeout(go, 50);
}
