// Application state (Svelte runes) + actions. Commands (commands.ts) call into this module.

import { ApiError, authHooks, createHttpApi, initFromUrl, isMock, setToken, type Api } from './api';
import type { DiffView } from './diffmodel';
import { buildSections, flatItems, type ListItem, type ListMode, type Section } from './lists';
import { createMockApi } from './mock';
import { applyEvent, emptyState, upsertEntry, type State } from './reduce';
import type { Decision, TaskView } from './types';

initFromUrl();
export const mock = isMock();
export const api: Api = mock ? createMockApi() : createHttpApi();

function lsGet(k: string): string | null {
  try { return localStorage.getItem(k); } catch { return null; }
}
function lsSet(k: string, v: string) {
  try { localStorage.setItem(k, v); } catch { /* ignore */ }
}

export type Tab = 'transcript' | 'diff' | 'pr';
export type PaletteScope = 'all' | 'commands' | 'tasks' | 'repos' | 'files' | 'prs';

/** Server-derived state, updated by the event reducer. */
export const store: State = $state(emptyState());

export const ui = $state({
  conn: 'connecting' as 'connecting' | 'open' | 'closed',
  unauthorized: false,
  listMode: (lsGet('orch.listMode') as ListMode | null) ?? ('inbox' as ListMode),
  cursor: 0,
  filter: '',
  taskId: null as string | null,
  tab: 'transcript' as Tab,
  focus: 'list' as 'list' | 'pane',
  mobilePane: false,
  palette: { open: false, scope: 'all' as PaletteScope },
  help: false,
  newTask: { open: false, repoId: null as string | null },
  composerTick: 0,
  layout: (lsGet('orch.diffLayout') as 'split' | 'unified' | null) ?? ('split' as 'split' | 'unified'),
  diff: { mode: 'whole', turn: 1, rangeFrom: 0, rangeTo: 0 } as DiffView,
  diffFiles: [] as string[],
  pendingKeys: '',
  toasts: [] as Array<{ id: number; text: string; kind: 'info' | 'error' }>,
  now: Date.now(),
});

setInterval(() => (ui.now = Date.now()), 15_000);

authHooks.onUnauthorized = (v) => (ui.unauthorized = v);

// ---------- toasts ----------
let toastId = 0;
export function toast(text: string, kind: 'info' | 'error' = 'info') {
  const id = ++toastId;
  ui.toasts.push({ id, text, kind });
  setTimeout(() => {
    ui.toasts = ui.toasts.filter((t) => t.id !== id);
  }, kind === 'error' ? 6000 : 2500);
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
export const diffCtl: {
  nextFile?: () => void; prevFile?: () => void; nextHunk?: () => void; prevHunk?: () => void;
  scrollToFile?: (path: string) => void;
} = {};

// ---------- sync ----------
const transcriptLoaded = new Set<string>();

export function startSync(): () => void {
  return api.connectEvents({
    onOpen() {
      ui.conn = 'open';
      void refetchAll();
    },
    onClose() {
      ui.conn = 'closed';
    },
    onEvent(e) {
      const fx = applyEvent(store, e);
      if (fx.refetchInbox) scheduleInbox();
    },
  });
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

export async function refetchAll() {
  try {
    const [tasks, repos, inbox, perms] = await Promise.all([
      api.listTasks(), api.listRepos(), api.inbox(), api.listPermissions(),
    ]);
    store.tasks = Object.fromEntries(tasks.map((t) => [t.id, t]));
    store.repos = repos;
    store.inbox = inbox;
    store.permissions = Object.fromEntries(perms.map((p) => [p.id, p]));
    if (ui.taskId) await loadTask(ui.taskId, true);
  } catch (e) {
    if (!(e instanceof ApiError && e.status === 401)) toast(errMsg(e), 'error');
  }
}

export async function loadTask(id: string, force = false) {
  if (transcriptLoaded.has(id) && !force) return;
  try {
    store.transcripts[id] ??= [];
    const list = store.transcripts[id];
    const after = transcriptLoaded.has(id) ? Math.max(0, (list[list.length - 1]?.seq ?? 1) - 1) : 0;
    const [tr, turns] = await Promise.all([api.transcript(id, after), api.turns(id)]);
    for (const e of tr.entries) upsertEntry(list, e);
    store.turns[id] = turns;
    transcriptLoaded.add(id);
  } catch (e) {
    toast(errMsg(e), 'error');
  }
}

export function saveToken(t: string) {
  setToken(t.trim());
  location.reload();
}

// ---------- derived helpers ----------
export function sections(): Section[] {
  return buildSections(ui.listMode, store.tasks, store.inbox, store.repos, ui.filter);
}
export const items = (): ListItem[] => flatItems(sections());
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
    const it = items()[ui.cursor];
    if (it?.inbox?.permission_id && store.permissions[it.inbox.permission_id]) return it.inbox.permission_id;
    if (it?.taskId) return pendingFor(it.taskId)[0]?.id ?? null;
  }
  if (ui.taskId) return pendingFor(ui.taskId)[0]?.id ?? null;
  return null;
}

// ---------- actions ----------
export function setListMode(m: ListMode) {
  ui.listMode = m;
  ui.cursor = 0;
  lsSet('orch.listMode', m);
}

export function openTask(id: string, opts: { focusPane?: boolean } = {}) {
  if (ui.taskId !== id) {
    ui.taskId = id;
    ui.diff = { mode: 'whole', turn: 1, rangeFrom: 0, rangeTo: 0 };
    ui.diffFiles = [];
  }
  ui.mobilePane = true;
  if (opts.focusPane ?? true) ui.focus = 'pane';
  void loadTask(id);
  const idx = items().findIndex((i) => i.taskId === id);
  if (idx >= 0) ui.cursor = idx;
}

export function setTab(t: Tab) {
  if (!ui.taskId) return;
  ui.tab = t;
}

export function toggleLayout() {
  ui.layout = ui.layout === 'split' ? 'unified' : 'split';
  lsSet('orch.diffLayout', ui.layout);
}

export async function decide(permissionId: string, decision: Decision, remember = false) {
  const p = store.permissions[permissionId];
  const r = await guard(api.decidePermission(permissionId, { decision, remember }));
  if (r && p) toast(`${decision === 'allow' ? 'Approved' : 'Denied'} ${p.tool}`);
}

export async function sendMessage(taskId: string, text: string): Promise<boolean> {
  const t = text.trim();
  if (!t) return false;
  const r = await guard(api.sendMessage(taskId, t));
  if (r) {
    store.transcripts[taskId] ??= [];
    const list = store.transcripts[taskId];
    upsertEntry(list, r.entry);
  }
  return !!r;
}

export async function interrupt(taskId: string) {
  const r = await guard(api.interrupt(taskId));
  if (r) toast('Interrupted');
}

export async function markDone(taskId: string) {
  try {
    await api.markDone(taskId, false);
    toast('Task marked done');
  } catch (e) {
    if (e instanceof ApiError && e.status === 409) {
      if (confirm(`${e.message}\n\nMark done anyway?`)) await guard(api.markDone(taskId, true));
    } else toast(errMsg(e), 'error');
  }
}

export async function createTask(repoId: string, prompt: string, title?: string) {
  const t = await guard(api.createTask({ repo_id: repoId, prompt, title: title || undefined, kind: 'work' }));
  if (t) {
    store.tasks[t.id] = t;
    setListMode('tasks');
    openTask(t.id);
    ui.tab = 'transcript';
  }
  return t;
}

export async function addRepo(url: string) {
  const r = await guard(api.addRepo(url));
  if (r) {
    if (!store.repos.some((x) => x.id === r.repo.id)) store.repos.push(r.repo);
    toast(`Added ${r.repo.name}`);
  }
  return r?.repo;
}

export async function discoverRepos() {
  const r = await guard(api.discoverRepos());
  if (r) {
    toast(`Imported ${r.imported.length}, already known ${r.already_known}`);
    store.repos = await api.listRepos();
  }
}

export function openPalette(scope: PaletteScope = 'all') {
  ui.palette = { open: true, scope };
}
export function startNewTask(repoId: string | null = null) {
  ui.newTask = { open: true, repoId };
}
