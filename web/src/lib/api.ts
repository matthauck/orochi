// Typed client for docs/api.md. Same-origin by default. The session token is kept in memory only
// (never localStorage, which WebKit/Chrome persist to disk): see `getToken`.

import type { Options } from './taskSettings';
import { FULL_WHOAMI, initialReauth, normalizeWhoami, onAuthorized, onUnauthorized, type ReauthState, type Whoami } from './scope';
import type {
  AttachmentRef,
  PrCommandKey,
  PrCommands,
  Comment,
  CommentStatus,
  Completions,
  Decision,
  CommitsResponse,
  DiffResponse,
  TaskBranch,
  ForgeEventItem,
  DrainStatus,
  ClaudeAuthStatus,
  CodexAuthStatus,
  BazelPoolStatus,
  BuildsStatus,
  KeyStatus,
  ForgeStatus,
  IgnoringEntry,
  InboxItem,
  Person,
  Team,
  PersonTag,
  PrDetailView,
  PrDiffResponse,
  PrRef,
  PrView,
  RemoveReviewRequestBody,
  RestoredMessage,
  RewindRestore,
  SnoozeBody,
  NewComment,
  OrochiEvent,
  PendingPermission,
  Repo,
  RuleFiring,
  RuleView,
  RulesStatus,
  SendCommentsResult,
  ReportChoice,
  ReportItem,
  ReportStatus,
  SendReportResult,
  Slot,
  TaskDeleteSummary,
  WorktreePrune,
  TaskKind,
  TaskView,
  TranscriptEntry,
  TurnRecord,
  UsageResponse,
} from './types';

export interface AgentRules {
  text: string;
  revision: string;
  path: string;
}

/** Key an older build stored the token under; removed on start. */
const LEGACY_TOKEN_KEY = 'orochi.token';
const MOCK_KEY = 'orochi.mock';

/** What to do with an unmerged branch when its task is archived. */
export type BranchChoice = 'delete' | 'keep';

export class ApiError extends Error {
  constructor(
    public status: number,
    public code: string,
    message: string,
  ) {
    super(message);
  }
}

// ---------- token + mock detection ----------

function safeGet(k: string): string | null {
  try {
    return localStorage.getItem(k);
  } catch {
    return null;
  }
}
function safeSet(k: string, v: string | null) {
  try {
    if (v === null) localStorage.removeItem(k);
    else localStorage.setItem(k, v);
  } catch {
    /* ignore */
  }
}

/** In-memory tokens. Order of use: a pasted one, `window.__OROCHI_TOKEN__` (the Mac/iOS shell
 * injects it at document start), the `?token=` of the page URL. */
let pastedToken: string | null = null;
let urlToken: string | null = null;
/** `?code=` of the page URL (from `orochi open`): a one-time login code, traded for a session by
 * [`redeemLoginCode`]. */
let urlCode: string | null = null;

/** `window.__OROCHI_TOKEN__` when the native shell (or the dev server) set one. */
function injectedToken(): string | null {
  const t = (globalThis as { __OROCHI_TOKEN__?: unknown }).__OROCHI_TOKEN__;
  return typeof t === 'string' && t ? t : null;
}

/** The token for requests: `window.__OROCHI_TOKEN__`, else `?token=` of the page URL, else none
 * (a token pasted into the access page wins over both, it only exists after a 401). */
export function getToken(): string | null {
  return pastedToken ?? injectedToken() ?? urlToken;
}
/** Keep a pasted token in memory only; a reload loses it (run `orochi open` again). */
export function setToken(t: string | null) {
  pastedToken = t;
}

/** Read `?token=`, `?code=` (and `?mock=1`) from the URL once and strip them from the address bar. The token
 * stays in memory; nothing token-shaped is written to storage, and an `orochi.token` entry an older
 * build left in localStorage is removed. */
export function initFromUrl(): void {
  safeSet(LEGACY_TOKEN_KEY, null);
  if (typeof location === 'undefined') return;
  const url = new URL(location.href);
  let changed = false;
  const t = url.searchParams.get('token');
  if (t) {
    urlToken = t;
    url.searchParams.delete('token');
    changed = true;
  }
  const c = url.searchParams.get('code');
  if (c) {
    urlCode = c;
    url.searchParams.delete('code');
    changed = true;
  }
  const m = url.searchParams.get('mock');
  if (m !== null) {
    safeSet(MOCK_KEY, m === '0' ? null : '1');
    url.searchParams.delete('mock');
    changed = true;
  }
  if (changed) history.replaceState(null, '', url.pathname + url.search + url.hash);
}

/** Trade the `?code=` from `orochi open` for a session token (`POST /api/login`, no auth). The
 * code works once; on failure (used, expired) the page asks for a token as without one. */
export async function redeemLoginCode(): Promise<void> {
  const code = urlCode;
  urlCode = null;
  if (!code || typeof fetch === 'undefined') return;
  try {
    const res = await fetch('/api/login', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ code }),
    });
    if (!res.ok) return;
    const v = (await res.json()) as { token?: unknown };
    if (typeof v.token === 'string' && v.token) urlToken = v.token;
  } catch {
    /* offline or old daemon: fall through to the access page */
  }
}

/** Test hook: forget the in-memory tokens. */
export function resetTokensForTest() {
  pastedToken = null;
  urlToken = null;
  urlCode = null;
}
export function isMock(): boolean {
  return import.meta.env.VITE_MOCK === '1' || safeGet(MOCK_KEY) === '1';
}

// ---------- interface ----------

export interface TaskQuery {
  include_done?: boolean;
  /** `true`: only archived tasks; `all`: archived and not. Default: hide archived. */
  archived?: 'true' | 'all';
  repo_id?: string;
  turn?: string;
}
export interface PrQuery {
  group?: string;
  role?: string;
  state?: string;
  forge?: string;
  repo_id?: string;
  author?: string;
  snoozed?: 'exclude' | 'only';
}
export interface FileLinesQuery {
  path: string;
  rev?: string;
  start?: number;
  end?: number;
}
export interface DiffQuery {
  from?: string;
  to?: string;
  /** Only these files (repeated `path=`). */
  paths?: string[];
}

/** Result of `POST /api/repos/:id/move`. */
export interface RepoMove {
  repo: Repo;
  from: string;
  to: string;
  moved: boolean;
  dry_run: boolean;
  claude_projects_moved: number;
  warnings: string[];
}

export interface Api {
  health(): Promise<{ ok: boolean; version: string }>;
  listRepos(): Promise<Repo[]>;
  addRepo(remote_url: string, pool_size?: number): Promise<{ repo: Repo; slots: Slot[] }>;
  /** Unregister a repo: `409` while it clones or has tasks that are not archived, and (without
   * `force`) when it has archived tasks, which `force` deletes with it. The clone stays on disk
   * unless `delete_files`. */
  deleteRepo(id: string, opts?: { force?: boolean; delete_files?: boolean }): Promise<void>;
  /** Point the repo at its remote's new URL (renamed / moved); tasks and worktrees stay. */
  renameRepo(id: string, remoteUrl: string): Promise<Repo>;
  /** Move a repo's clone under `repos_root` (`POST /api/repos/:id/move`); without `path` to
   * where `repos_layout` puts it. `dry_run` only reports the target. */
  moveRepo(id: string, opts?: { path?: string; dry_run?: boolean; force?: boolean }): Promise<RepoMove>;
  discoverRepos(path?: string): Promise<{ imported: Repo[]; already_known: number }>;
  pruneWorktrees(dryRun: boolean): Promise<WorktreePrune>;
  listSlots(repoId: string): Promise<Slot[]>;
  /** `revision` changes with the text; a put naming an older one is refused (409). */
  getAgentRules(repoId: string): Promise<AgentRules>;
  putAgentRules(repoId: string, text: string, revision?: string): Promise<AgentRules>;
  listTasks(q?: TaskQuery): Promise<TaskView[]>;
  createTask(req: {
    repo_id: string;
    prompt: string;
    title?: string;
    kind?: TaskKind;
    permission_mode?: string;
    model?: string;
    effort?: string;
    /** Ids from `uploadNewAttachment`. */
    attachments?: string[];
  }): Promise<TaskView>;
  getTask(id: string): Promise<TaskView>;
  /** `null` clears a field back to the configured default. */
  updateTaskSettings(id: string, body: Partial<Record<'permission_mode' | 'model' | 'effort' | 'base_branch' | 'parent_id', string | null>> & { title?: string; auto_resume?: boolean | null }): Promise<TaskView>;
  listBaseBranches(repoId: string): Promise<{ default_branch: string; branches: string[] }>;
  options(): Promise<Options>;
  /** `steer`: write to the agent right away even if a turn is running (not withdrawable). */
  sendMessage(
    id: string,
    text: string,
    steer?: boolean,
    attachments?: string[],
    pasted?: Array<{ start: number; len: number }>,
    /** Hold it until the usage window resets (`409` when no reset is known). */
    atReset?: boolean,
  ): Promise<{ queued: boolean; entry: TranscriptEntry }>;
  /** Upload one file (raw bytes, `Content-Type` = the blob's type, `name` as a query param); the id goes into `sendMessage`. */
  uploadAttachment(id: string, file: Blob, name?: string): Promise<AttachmentRef>;
  /** The same for a task that does not exist yet; the id goes into `createTask`. */
  uploadNewAttachment(file: Blob, name?: string): Promise<AttachmentRef>;
  /** The stored bytes of an attachment (fetched with the auth header; shown through a blob URL). */
  fetchAttachment(id: string, attId: string): Promise<Blob>;
  completions(id: string): Promise<Completions>;
  /** For the New task dialog: a repo's names (repo cache, else a scan), or the user's own with no repo. */
  repoCompletions(repoId: string | null): Promise<Completions>;
  /** Interrupts the turn; queued (undelivered) messages are withdrawn and returned. */
  interrupt(id: string, opts?: { keep_queued?: boolean; snap_back?: boolean }): Promise<{ ok: boolean; restored: Array<{ seq: number; text: string; attachments?: AttachmentRef[] }>; snapped?: { seq: number; text: string; attachments?: AttachmentRef[] } }>;
  /** Stop one running subagent / background job by its tool_use id (404 not running, 409 the harness cannot). */
  stopActivity(id: string, subworkId: string): Promise<{ ok: boolean }>;
  /** Move a foreground command / subagent (by tool_use id; all of them when absent) to the background, like Ctrl+B (404 not in the foreground, 409 nothing is / the harness cannot). */
  background(id: string, toolUseId?: string): Promise<{ ok: boolean }>;
  /** Run a `!` shell command in the task's worktree (409 when it has none yet). */
  runShell(id: string, command: string): Promise<{ entry: TranscriptEntry }>;
  /** Stop a running shell command; resolves with its entry once it ended. */
  killShell(id: string, runId: string): Promise<{ entry: TranscriptEntry }>;
  /** Go back to before user message `seq` (conversation, files or both); `restored` is that message, for the box. */
  rewind(id: string, seq: number, restore: RewindRestore): Promise<{ entry: TranscriptEntry; restored?: RestoredMessage; turn: number; code: boolean }>;
  /** A new task continuing from before user message `seq` (from now when absent). */
  fork(id: string, seq?: number, title?: string): Promise<{ task: TaskView; restored?: RestoredMessage }>;
  /** Take back one queued message (409 if it was already delivered). */
  withdrawMessage(id: string, seq: number): Promise<{ restored: Array<{ seq: number; text: string; attachments?: AttachmentRef[] }> }>;
  /** Write one queued (held) message to the agent now (409 if it is not held any more). */
  steerQueuedMessage(id: string, seq: number): Promise<{ queued: boolean; entry: TranscriptEntry }>;
  /** Finish (if not done) and hide; 409 on unsaved work unless `force`. */
  /** `children`: archive the tasks grouped under it too. A merged branch is deleted; an */
  /** unmerged one is 409 `branch_unmerged` unless `branch` says to delete or keep it. */
  /** `killTerminal`: stop what still runs in the task's terminal (else `409 terminal_busy`). */
  /** `allowOpenFollowUps`: archive even with follow-ups still open (else `409 open_follow_ups`). */
  archiveTask(id: string, force?: boolean, children?: boolean, branch?: BranchChoice, killTerminal?: boolean, allowOpenFollowUps?: boolean): Promise<TaskView>;
  unarchiveTask(id: string): Promise<TaskView>;
  deleteTask(id: string, dryRun: boolean): Promise<TaskDeleteSummary>;
  markSeen(id: string): Promise<{ seen_turn: number }>;
  transcript(
    id: string,
    after?: number,
    limit?: number,
  ): Promise<{ entries: TranscriptEntry[]; last_seq: number }>;
  /** Who this credential is; an older daemon (404) counts as full scope. */
  whoami(): Promise<Whoami>;
  listPermissions(): Promise<PendingPermission[]>;
  decidePermission(
    id: string,
    body: { decision: Decision; message?: string; answers?: Record<string, string> },
  ): Promise<{ ok: boolean }>;
  inbox(): Promise<InboxItem[]>;
  turns(id: string): Promise<TurnRecord[]>;
  /** Branches the task's worktree has had checked out, and their PRs (docs/api.md). */
  taskBranches(id: string): Promise<TaskBranch[]>;
  /** The end of a background job's output (`id` = its tool_use_id); 404 when none was recorded or the file is gone. */
  backgroundOutput(id: string, subworkId: string): Promise<{ offset: number; data: string; output_bytes: number; running: boolean }>;
  /** `signal` aborts the request (the daemon then stops its git work); it rejects with code `aborted`. */
  diff(id: string, q?: DiffQuery, signal?: AbortSignal): Promise<DiffResponse>;
  commits(id: string): Promise<CommitsResponse>;
  /** Lines of one file on a diff side (expand context). */
  fileLines(id: string, q: FileLinesQuery): Promise<{ lines: string[]; total: number }>;
  usage(): Promise<UsageResponse>;
  // M2: line comments (docs/api-m2.md)
  listComments(taskId: string, status?: CommentStatus): Promise<Comment[]>;
  createComment(taskId: string, c: NewComment): Promise<Comment>;
  updateComment(
    taskId: string,
    commentId: string,
    patch: { body?: string; status?: CommentStatus; reactions?: string[] },
  ): Promise<Comment>;
  deleteComment(taskId: string, commentId: string): Promise<void>;
  sendComments(
    taskId: string,
    req: { comment_ids?: string[]; note?: string },
  ): Promise<SendCommentsResult>;
  // Task report (docs/report.md)
  listReport(taskId: string): Promise<ReportItem[]>;
  patchReportItem(
    taskId: string,
    itemId: string,
    patch: { response?: { choice: ReportChoice; note?: string } | null; status?: ReportStatus },
  ): Promise<ReportItem>;
  sendReport(taskId: string): Promise<SendReportResult>;
  // M3: PR inbox (docs/api-m3.md)
  listPrs(q?: PrQuery): Promise<PrView[]>;
  getPr(ref: PrRef): Promise<PrDetailView>;
  prSeen(ref: PrRef): Promise<PrView>;
  /** Mark unread (docs/api-inbox.md). */
  prUnseen(ref: PrRef): Promise<PrView>;
  /** Re-fetch one PR from the forge now. */
  prRefresh(ref: PrRef): Promise<PrDetailView>;
  /** Changed files with patches, in the task-diff shape. */
  prDiff(ref: PrRef, signal?: AbortSignal): Promise<PrDiffResponse>;
  /** Drop my (or one of my teams') review request on the forge. */
  prRemoveReviewRequest(ref: PrRef, body: RemoveReviewRequestBody): Promise<PrView>;
  prSnooze(ref: PrRef, body: SnoozeBody): Promise<PrView>;
  prUnsnooze(ref: PrRef): Promise<PrView>;
  /** Watch a mirrored PR for 30 days / stop watching it. */
  prWatch(ref: PrRef): Promise<PrView>;
  prUnwatch(ref: PrRef): Promise<PrView>;
  /** Watch any PR by link (`https://host/o/r/pull/n` or `o/r#n`), fetching it first. */
  prWatchLink(url: string): Promise<PrView>;
  /** `blank`: start the session with no first message (it waits for the user's). */
  prTask(ref: PrRef, req: { kind: 'review' | 'work'; prompt?: string; blank?: boolean }): Promise<TaskView>;
  listPeople(): Promise<Person[]>;
  /** My teams and their members (cached by the daemon; refreshed hourly). */
  teams(): Promise<Team[]>;
  setPerson(login: string, tags: PersonTag[]): Promise<Person>;
  snoozeTask(id: string, body: SnoozeBody): Promise<TaskView>;
  unsnoozeTask(id: string): Promise<TaskView>;
  ignoring(): Promise<IgnoringEntry[]>;
  /** Whether a daemon restart is pending (agents are asked to wrap up). */
  drainStatus(): Promise<DrainStatus>;
  /** The daemon host's Claude login; `refresh` skips the daemon's one-minute cache. */
  claudeAuth(refresh?: boolean): Promise<ClaudeAuthStatus>;
  /** Start `claude auth login` on the host; resolves once it printed the sign-in URL. */
  claudeLoginStart(console?: boolean): Promise<ClaudeAuthStatus>;
  /** Hand the code from the sign-in page to the waiting login; resolves once it finished. */
  claudeLoginCode(code: string, id?: string): Promise<ClaudeAuthStatus>;
  claudeLoginCancel(): Promise<ClaudeAuthStatus>;
  /** The daemon host's Codex login; `refresh` skips the daemon's one-minute cache. */
  codexAuth(refresh?: boolean): Promise<CodexAuthStatus>;
  bazelPool(): Promise<BazelPoolStatus>;
  bazelPoolInstall(): Promise<BazelPoolStatus>;
  builds(): Promise<BuildsStatus>;
  /** Start a ChatGPT sign-in on the host (a code to enter at a URL, or `browser` on the host); resolves once Codex has the URL. */
  codexLoginStart(method?: 'device_code' | 'browser'): Promise<CodexAuthStatus>;
  codexLoginCancel(): Promise<CodexAuthStatus>;
  forgeStatus(): Promise<ForgeStatus[]>;
  forgePoll(forge?: string): Promise<ForgeStatus[]>;
  /** ssh keys the daemon holds. */
  keys(): Promise<KeyStatus[]>;
  /** Decrypt a locked key; `400` for a wrong passphrase. */
  unlockKey(keyFile: string, passphrase: string): Promise<KeyStatus>;
  forgeEvents(opts?: { limit?: number; forge?: string }): Promise<ForgeEventItem[]>;
  // M4: rules (docs/api-m4.md)
  listRules(): Promise<RuleView[]>;
  rulesStatus(): Promise<RulesStatus>;
  reloadRules(): Promise<RulesStatus & { rules: RuleView[] }>;
  reloadConfig(): Promise<{ applied: boolean; restart_required: string[] }>;
  /** `[pr_commands]` values (docs/api.md). */
  prCommands(): Promise<PrCommands>;
  /** Set some `[pr_commands]` keys in config.toml and reload it. */
  setPrCommands(patch: Partial<Record<PrCommandKey, string>>): Promise<PrCommands & { restart_required: string[] }>;
  setRuleEnabled(name: string, enabled: boolean): Promise<RuleView>;
  ruleFirings(q?: { rule?: string; limit?: number }): Promise<RuleFiring[]>;
  /** Subscribe to the event stream. Returns an unsubscribe function. */
  connectEvents(h: EventHandlers): () => void;
}

export interface EventHandlers {
  onEvent(e: OrochiEvent): void;
  /** Called on every (re)connect, after the socket opens: refetch state here. */
  onOpen(): void;
  onClose(): void;
}

// ---------- real client ----------

function qs(params: Record<string, string | number | boolean | undefined>): string {
  const u = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v !== undefined && v !== '') u.set(k, String(v));
  const s = u.toString();
  return s ? `?${s}` : '';
}

/** Set by the app store: called with true on 401, false on any successful response. */
export const authHooks: { onUnauthorized: (v: boolean) => void } = { onUnauthorized: () => {} };

/** A native shell (Mac/iOS app) can fetch a fresh token when the daemon forgot ours (restart or revoke). */
function nativeReauth(): { postMessage(m: unknown): void } | null {
  const w = globalThis as unknown as { webkit?: { messageHandlers?: { orochiReauth?: { postMessage(m: unknown): void } } } };
  return w.webkit?.messageHandlers?.orochiReauth ?? null;
}
let reauth: ReauthState = initialReauth();
function got401() {
  const native = nativeReauth();
  const step = onUnauthorized(reauth, Date.now(), !!native);
  reauth = step.state;
  if (step.post) {
    try {
      native?.postMessage({});
    } catch {
      /* the shell is gone; the paste page follows after the grace period */
    }
  }
  authHooks.onUnauthorized(step.showPaste);
}
function gotOk() {
  reauth = onAuthorized(reauth);
  authHooks.onUnauthorized(false);
}

/** Like `req` for non-JSON bodies / responses: the caller reads the returned `Response`. */
async function reqRaw<T = unknown>(method: string, path: string, body?: Blob): Promise<Response & { json(): Promise<T> }> {
  const headers: Record<string, string> = {};
  const tok = getToken();
  if (tok) headers['Authorization'] = `Bearer ${tok}`;
  if (body) headers['Content-Type'] = body.type || 'application/octet-stream';
  let res: Response;
  try {
    res = await fetch(path, { method, headers, body });
  } catch (e) {
    throw new ApiError(0, 'network', e instanceof Error ? e.message : 'network error');
  }
  if (!res.ok) {
    let code = 'internal';
    let message = res.statusText;
    try {
      const j = await res.json();
      code = j?.error?.code ?? code;
      message = j?.error?.message ?? message;
    } catch {
      /* non-JSON error body */
    }
    if (res.status === 401) got401();
    throw new ApiError(res.status, code, message);
  }
  gotOk();
  return res as Response & { json(): Promise<T> };
}

async function req<T>(method: string, path: string, body?: unknown, signal?: AbortSignal): Promise<T> {
  const headers: Record<string, string> = {};
  const tok = getToken();
  if (tok) headers['Authorization'] = `Bearer ${tok}`;
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  let res: Response;
  try {
    res = await fetch(path, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
      signal,
    });
  } catch (e) {
    if (signal?.aborted) throw new ApiError(0, 'aborted', 'cancelled');
    throw new ApiError(0, 'network', e instanceof Error ? e.message : 'network error');
  }
  if (!res.ok) {
    let code = 'internal';
    let message = res.statusText;
    try {
      const j = await res.json();
      code = j?.error?.code ?? code;
      message = j?.error?.message ?? message;
    } catch {
      /* non-JSON error body */
    }
    if (res.status === 401) got401();
    throw new ApiError(res.status, code, message);
  }
  gotOk();
  if (res.status === 204) return undefined as T;
  return (await res.json()) as T;
}

export function prPath(r: PrRef): string {
  const e = encodeURIComponent;
  return `/api/prs/${e(r.forge)}/${e(r.owner)}/${e(r.repo)}/${r.number}`;
}

export function eventsUrl(): string {
  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  const tok = getToken();
  return `${proto}//${location.host}/api/events${tok ? `?token=${encodeURIComponent(tok)}` : ''}`;
}

/** WebSocket with exponential-backoff auto-reconnect. */
function connectWs(h: EventHandlers): () => void {
  let ws: WebSocket | null = null;
  let stopped = false;
  let attempt = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const open = () => {
    if (stopped) return;
    ws = new WebSocket(eventsUrl());
    ws.onopen = () => {
      attempt = 0;
      h.onOpen();
    };
    ws.onmessage = (m) => {
      try {
        h.onEvent(JSON.parse(String(m.data)) as OrochiEvent);
      } catch (e) {
        console.warn('bad event frame', e);
      }
    };
    ws.onclose = () => {
      h.onClose();
      if (stopped) return;
      const delay = Math.min(10_000, 500 * 2 ** attempt++);
      timer = setTimeout(open, delay);
    };
    ws.onerror = () => ws?.close();
  };
  open();
  return () => {
    stopped = true;
    clearTimeout(timer);
    ws?.close();
  };
}

export function createHttpApi(): Api {
  return {
    health: () => req('GET', '/api/health'),
    listRepos: () => req('GET', '/api/repos'),
    addRepo: (remote_url, pool_size) => req('POST', '/api/repos', { remote_url, pool_size }),
    deleteRepo: (id, opts) =>
      req('DELETE', `/api/repos/${id}${qs({ force: opts?.force ? 'true' : undefined, delete_files: opts?.delete_files ? 'true' : undefined })}`),
    renameRepo: (id, remote_url) => req('POST', `/api/repos/${id}/rename`, { remote_url }),
    moveRepo: (id, opts = {}) => req('POST', `/api/repos/${id}/move`, opts),
    discoverRepos: (path) => req('POST', '/api/repos/discover', path ? { path } : {}),
    pruneWorktrees: (dryRun) => req('POST', `/api/worktrees/prune${qs({ dry_run: dryRun || undefined })}`, {}),
    listSlots: (id) => req('GET', `/api/repos/${id}/slots`),
    getAgentRules: (id) => req('GET', `/api/repos/${encodeURIComponent(id)}/agent-rules`),
    putAgentRules: (id, text, revision) =>
      req('PUT', `/api/repos/${encodeURIComponent(id)}/agent-rules`, { text, revision }),
    listTasks: (q = {}) =>
      req('GET', `/api/tasks${qs({ include_done: q.include_done, archived: q.archived, repo_id: q.repo_id, turn: q.turn })}`),
    createTask: (r) => req('POST', '/api/tasks', r),
    getTask: (id) => req('GET', `/api/tasks/${id}`),
    updateTaskSettings: (id, body) => req('PATCH', `/api/tasks/${id}`, body),
    listBaseBranches: (id) => req('GET', `/api/repos/${encodeURIComponent(id)}/branches`),
    options: () => req('GET', '/api/options'),
    sendMessage: (id, text, steer, attachments, pasted, atReset) =>
      req('POST', `/api/tasks/${id}/messages`, {
        text,
        ...(steer ? { steer: true } : {}),
        ...(attachments?.length ? { attachments } : {}),
        ...(pasted?.length ? { pasted } : {}),
        ...(atReset ? { at_reset: true } : {}),
      }),
    uploadAttachment: (id, file, name) =>
      reqRaw<AttachmentRef>('POST', `/api/tasks/${id}/attachments${name ? `?name=${encodeURIComponent(name)}` : ''}`, file).then((r) => r.json()),
    uploadNewAttachment: (file, name) =>
      reqRaw<AttachmentRef>('POST', `/api/attachments${name ? `?name=${encodeURIComponent(name)}` : ''}`, file).then((r) => r.json()),
    fetchAttachment: (id, attId) => reqRaw('GET', `/api/tasks/${id}/attachments/${encodeURIComponent(attId)}`).then((r) => r.blob()),
    completions: (id) => req('GET', `/api/tasks/${id}/completions`),
    repoCompletions: (repoId) => req('GET', repoId ? `/api/repos/${encodeURIComponent(repoId)}/completions` : '/api/completions'),
    interrupt: (id, opts) => req('POST', `/api/tasks/${id}/interrupt`, opts ?? {}),
    stopActivity: (id, subworkId) => req('POST', `/api/tasks/${id}/activity/${encodeURIComponent(subworkId)}/stop`),
    background: (id, toolUseId) => req('POST', `/api/tasks/${id}/background`, toolUseId ? { tool_use_id: toolUseId } : {}),
    backgroundOutput: (id, subworkId) => req('GET', `/api/tasks/${id}/activity/${encodeURIComponent(subworkId)}/output`),
    runShell: (id, command) => req('POST', `/api/tasks/${id}/shell`, { command }),
    killShell: (id, runId) => req('POST', `/api/tasks/${id}/shell/${encodeURIComponent(runId)}/kill`),
    withdrawMessage: (id, seq) => req('DELETE', `/api/tasks/${id}/messages/${seq}`),
    rewind: (id, seq, restore) => req('POST', `/api/tasks/${id}/rewind`, { seq, restore }),
    fork: (id, seq, title) => req('POST', `/api/tasks/${id}/fork`, { ...(seq !== undefined ? { seq } : {}), ...(title ? { title } : {}) }),
    steerQueuedMessage: (id, seq) => req('POST', `/api/tasks/${id}/messages/${seq}/steer`),
    archiveTask: (id, force = false, children = false, branch, killTerminal = false, allowOpenFollowUps = false) =>
      req('POST', `/api/tasks/${id}/archive`, { force, ...(children ? { children } : {}), ...(branch ? { branch } : {}), ...(killTerminal ? { kill_terminal: true } : {}), ...(allowOpenFollowUps ? { allow_open_follow_ups: true } : {}) }),
    unarchiveTask: (id) => req('POST', `/api/tasks/${id}/unarchive`),
    deleteTask: (id, dryRun) => req('DELETE', `/api/tasks/${id}${qs({ dry_run: dryRun || undefined })}`),
    markSeen: (id) => req('POST', `/api/tasks/${id}/seen`),
    transcript: (id, after = 0, limit = 500) =>
      req('GET', `/api/tasks/${id}/transcript${qs({ after, limit })}`),
    listPermissions: () => req('GET', '/api/permissions'),
    whoami: () =>
      req<unknown>('GET', '/api/whoami').then(normalizeWhoami, (e) => {
        if (e instanceof ApiError && e.status === 404) return FULL_WHOAMI;
        throw e;
      }),
    decidePermission: (id, body) => req('POST', `/api/permissions/${id}`, body),
    inbox: () => req('GET', '/api/inbox'),
    turns: (id) => req('GET', `/api/tasks/${id}/turns`),
    taskBranches: (id) => req('GET', `/api/tasks/${id}/branches`),
    fileLines: (id, q) => req('GET', `/api/tasks/${id}/file${qs({ path: q.path, rev: q.rev, start: q.start, end: q.end })}`),
    diff: (id, q = {}, signal) => {
      const extra = (q.paths ?? []).map((p) => `&path=${encodeURIComponent(p)}`).join('');
      const base = qs({ from: q.from, to: q.to });
      return req('GET', `/api/tasks/${id}/diff${base || (extra ? '?' : '')}${base ? extra : extra.slice(1)}`, undefined, signal);
    },
    commits: (id) => req('GET', `/api/tasks/${id}/commits`),
    usage: () => req('GET', '/api/usage'),
    listComments: (id, status) => req('GET', `/api/tasks/${id}/comments${qs({ status })}`),
    createComment: (id, c) => req('POST', `/api/tasks/${id}/comments`, c),
    updateComment: (id, cid, patch) => req('PATCH', `/api/tasks/${id}/comments/${cid}`, patch),
    deleteComment: (id, cid) => req('DELETE', `/api/tasks/${id}/comments/${cid}`),
    sendComments: (id, r) => req('POST', `/api/tasks/${id}/comments/send`, r),
    listReport: (id) => req('GET', `/api/tasks/${id}/report`),
    patchReportItem: (id, item, patch) => req('PATCH', `/api/tasks/${id}/report/${item}`, patch),
    sendReport: (id) => req('POST', `/api/tasks/${id}/report/send`, {}),
    listPrs: (q = {}) => req('GET', `/api/prs${qs({ ...q })}`),
    getPr: (r) => req('GET', prPath(r)),
    prSeen: (r) => req('POST', `${prPath(r)}/seen`),
    prUnseen: (r) => req('DELETE', `${prPath(r)}/seen`),
    prRefresh: (r) => req('POST', `${prPath(r)}/refresh`),
    prDiff: (r, signal) => req('GET', `${prPath(r)}/diff`, undefined, signal),
    prRemoveReviewRequest: (r, b) => req('POST', `${prPath(r)}/review-request/remove`, b),
    prSnooze: (r, b) => req('POST', `${prPath(r)}/snooze`, b),
    prUnsnooze: (r) => req('DELETE', `${prPath(r)}/snooze`),
    prWatch: (r) => req('POST', `${prPath(r)}/watch`, {}),
    prUnwatch: (r) => req('DELETE', `${prPath(r)}/watch`),
    prWatchLink: (url) => req('POST', '/api/prs/watch', { url }),
    prTask: (r, b) => req('POST', `${prPath(r)}/task`, b),
    listPeople: () => req('GET', '/api/people'),
    teams: () => req('GET', '/api/teams'),
    setPerson: (login, tags) => req('PUT', `/api/people/${encodeURIComponent(login)}`, { tags }),
    snoozeTask: (id, b) => req('POST', `/api/tasks/${id}/snooze`, b),
    unsnoozeTask: (id) => req('DELETE', `/api/tasks/${id}/snooze`),
    ignoring: () => req('GET', '/api/reports/ignoring'),
    drainStatus: () => req('GET', '/api/drain'),
    claudeAuth: (refresh) => req('GET', refresh ? '/api/claude/auth?refresh=true' : '/api/claude/auth'),
    claudeLoginStart: (console) => req('POST', '/api/claude/auth/login', { console: !!console }),
    claudeLoginCode: (code, id) => req('POST', '/api/claude/auth/login/code', { code, id }),
    claudeLoginCancel: () => req('DELETE', '/api/claude/auth/login'),
    codexAuth: (refresh) => req('GET', refresh ? '/api/codex/auth?refresh=true' : '/api/codex/auth'),
    bazelPool: () => req('GET', '/api/bazel-pool'),
    bazelPoolInstall: () => req('POST', '/api/bazel-pool/install'),
    builds: () => req('GET', '/api/builds'),
    codexLoginStart: (method) => req('POST', '/api/codex/auth/login', { method: method ?? 'device_code' }),
    codexLoginCancel: () => req('DELETE', '/api/codex/auth/login'),
    forgeStatus: () => req('GET', '/api/forge/status'),
    forgePoll: (forge) => req('POST', '/api/forge/poll', forge ? { forge } : {}),
    keys: () => req('GET', '/api/keys'),
    unlockKey: (key_file, passphrase) => req('POST', '/api/keys/unlock', { key_file, passphrase }),
    forgeEvents: (o = {}) => {
      const q = new URLSearchParams();
      if (o.limit) q.set('limit', String(o.limit));
      if (o.forge) q.set('forge', o.forge);
      const s = q.toString();
      return req('GET', `/api/forge/events${s ? `?${s}` : ''}`);
    },
    listRules: () => req('GET', '/api/rules'),
    rulesStatus: () => req('GET', '/api/rules/status'),
    reloadRules: () => req('POST', '/api/rules/reload'),
    reloadConfig: () => req('POST', '/api/config/reload'),
    prCommands: () => req('GET', '/api/config/pr_commands'),
    setPrCommands: (patch) => req('PUT', '/api/config/pr_commands', patch),
    setRuleEnabled: (name, enabled) => req('PATCH', `/api/rules/${encodeURIComponent(name)}`, { enabled }),
    ruleFirings: (q = {}) => req('GET', `/api/rules/firings${qs({ rule: q.rule, limit: q.limit })}`),
    connectEvents: connectWs,
  };
}
