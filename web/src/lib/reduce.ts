// Pure event reducer: applies one WS event to the client state (mutating; callers pass a reactive proxy).

import type {
  Comment,
  ReportItem,
  DrainStatus,
  ClaudeAuthStatus,
  CodexAuthStatus,
  BazelPoolStatus,
  BuildsStatus,
  KeyStatus,
  ForgeStatus,
  InboxItem,
  OrochiEvent,
  Person,
  Team,
  PendingPermission,
  PrDetailView,
  PrRef,
  PrView,
  Repo,
  RuleFiring,
  RuleView,
  TaskView,
  TranscriptEntry,
  TurnRecord,
  UsageResponse,
} from './types';
import { applyShellChunk } from './shell';
import { applyBgChunk, bgKey, type BgOutput } from './bgoutput';

export interface State {
  version: string | null;
  tasks: Record<string, TaskView>;
  repos: Repo[];
  inbox: InboxItem[];
  permissions: Record<string, PendingPermission>;
  transcripts: Record<string, TranscriptEntry[]>;
  turns: Record<string, TurnRecord[]>;
  /** Bumped on `diff_changed`; live diff views refetch when it changes. */
  diffVersion: Record<string, number>;
  /** Background job output by `bgKey(task, tool_use_id)` (live chunks, plus the tail a view fetched). */
  bgOutput: Record<string, BgOutput>;
  /** M2: line comments per task, ascending by created_at. */
  comments: Record<string, Comment[]>;
  /** Task report items per task (docs/report.md), ascending by created_at. */
  report: Record<string, ReportItem[]>;
  /** M3: mirrored PRs keyed by `prKey`. */
  prs: Record<string, PrView>;
  /** M3: last fetched PR detail per `prKey`. */
  prDetail: Record<string, PrDetailView>;
  forge: ForgeStatus[];
  /** Restart pending (daemon draining); `null` until loaded. */
  drain: DrainStatus | null;
  /** The daemon host's Claude login; `null` until loaded (or an older daemon). */
  claudeAuth: ClaudeAuthStatus | null;
  codexAuth: CodexAuthStatus | null;
  bazelPool: BazelPoolStatus | null;
  /** The memory gate's builds (`GET /api/builds`, `builds` event). */
  builds: BuildsStatus | null;
  /** ssh keys the daemon holds (`GET /api/keys`). */
  keys: KeyStatus[];
  /** Usage report (subscription limits + cost); `null` until loaded. */
  usage: UsageResponse | null;
  people: Person[];
  /** My teams and their members; loaded lazily by the people palette. */
  teams: Team[];
  rules: RuleView[];
  /** M4: recent rule firings, newest first. */
  firings: RuleFiring[];
}

/** Stable key for a PR (owner/repo are case-insensitive on the wire). */
export function prKey(r: PrRef): string {
  return `${r.forge}/${r.owner}/${r.repo}#${r.number}`.toLowerCase();
}

/**
 * Is this task's conversation held in memory (opened or prefetched, see `loadTask`)? Events for any other
 * task must not store its transcript, turns, comments or job output: nothing would ever free them, and
 * opening the task fetches them all.
 */
export const isHeld = (s: State, taskId: string): boolean => !!s.transcripts[taskId];

/** Forget what is held of a task besides its list row. Opening it again fetches it. */
export function dropTaskData(s: State, taskId: string): void {
  delete s.transcripts[taskId];
  delete s.turns[taskId];
  delete s.comments[taskId];
  delete s.report[taskId];
  const jobs = bgKey(taskId, '');
  for (const k of Object.keys(s.bgOutput)) if (k.startsWith(jobs)) delete s.bgOutput[k];
}

export function emptyState(): State {
  return {
    version: null,
    tasks: {},
    repos: [],
    inbox: [],
    permissions: {},
    transcripts: {},
    turns: {},
    diffVersion: {},
    bgOutput: {},
    comments: {},
    report: {},
    prs: {},
    prDetail: {},
    forge: [],
    drain: null,
    claudeAuth: null,
    codexAuth: null,
    bazelPool: null,
    builds: null,
    keys: [],
    usage: null,
    people: [],
    teams: [],
    rules: [],
    firings: [],
  };
}

/**
 * [`upsertEntry`] for a request's reply, which may arrive after the events that followed it:
 * a reply never turns a message the daemon already delivered back into a queued one.
 */
export function upsertReplyEntry(list: TranscriptEntry[], e: TranscriptEntry): void {
  const queued = e.type === 'user_message' && e.queued;
  if (queued && list.some((x) => x.seq === e.seq && x.type === 'user_message' && !x.queued)) return;
  upsertEntry(list, e);
}

/** Insert or replace by `seq`, keeping ascending order. */
export function upsertEntry(list: TranscriptEntry[], e: TranscriptEntry): void {
  const last = list[list.length - 1];
  if (!last || e.seq > last.seq) {
    list.push(e);
    return;
  }
  // Streaming updates usually hit a recent entry: search from the end.
  for (let i = list.length - 1; i >= 0; i--) {
    if (list[i].seq === e.seq) {
      list[i] = e;
      return;
    }
    if (list[i].seq < e.seq) {
      list.splice(i + 1, 0, e);
      return;
    }
  }
  list.unshift(e);
}

/**
 * Add an entry an HTTP response returned (e.g. a sent message) unless the list already has that
 * seq: the `transcript_appended` event may have brought it first, and possibly a newer state of
 * it (a queued message already flipped to delivered), which a stale response must not undo.
 */
export function addEntryIfAbsent(list: TranscriptEntry[], e: TranscriptEntry): void {
  if (list.some((x) => x.seq === e.seq)) return;
  upsertEntry(list, e);
}

/**
 * Apply a fetched transcript page. Entries a `transcript_appended` event delivered while the
 * fetch was in flight (`live`) are newer than the response and are kept as they are.
 */
export function mergeFetched(list: TranscriptEntry[], fetched: readonly TranscriptEntry[], live: ReadonlySet<number>): void {
  for (const e of fetched) if (!live.has(e.seq)) upsertEntry(list, e);
}

function upsertBy<T>(list: T[], item: T, same: (a: T) => boolean) {
  const i = list.findIndex(same);
  if (i >= 0) list[i] = item;
  else list.push(item);
}

export function upsertComment(s: State, c: Comment): void {
  s.comments[c.task_id] ??= [];
  const list = s.comments[c.task_id];
  const i = list.findIndex((x) => x.id === c.id);
  if (i >= 0) list[i] = c;
  else {
    list.push(c);
    list.sort((a, b) => (a.created_at < b.created_at ? -1 : a.created_at > b.created_at ? 1 : a.id < b.id ? -1 : 1));
  }
}

/** Upsert a report item, only into a report that is loaded (a later fetch brings the rest). */
export function upsertReportItem(s: State, it: ReportItem): void {
  const list = s.report[it.task_id];
  if (!list) return;
  const i = list.findIndex((x) => x.id === it.id);
  if (i >= 0) list[i] = it;
  else {
    list.push(it);
    list.sort((a, b) => (a.created_at < b.created_at ? -1 : a.created_at > b.created_at ? 1 : a.id < b.id ? -1 : 1));
  }
}

export interface Effects {
  /** Inbox membership changed: caller should refetch `GET /api/inbox`. */
  refetchInbox?: boolean;
  /** Rule counters changed: caller should refetch `GET /api/rules`. */
  refetchRules?: boolean;
  /** Limits changed: caller should refetch `GET /api/usage` for the cost beside them. */
  refetchUsage?: boolean;
  /** A background clone finished (`repoReady`) or failed (`repoFailed`). */
  repoReady?: Repo;
  repoFailed?: Repo;
}

export function applyEvent(s: State, ev: OrochiEvent): Effects {
  switch (ev.type) {
    case 'hello':
      s.version = ev.version;
      return {};
    case 'task_updated':
      s.tasks[ev.task.id] = ev.task;
      return {};
    case 'task_removed':
      delete s.tasks[ev.task_id];
      delete s.diffVersion[ev.task_id];
      dropTaskData(s, ev.task_id);
      s.inbox = s.inbox.filter((i) => i.task_id !== ev.task_id);
      return {};
    case 'session_state_changed': {
      const t = s.tasks[ev.task_id];
      if (t) {
        t.agent_state = ev.state;
        t.turn = ev.turn;
      }
      return {};
    }
    case 'transcript_appended': {
      const list = s.transcripts[ev.entry.task_id];
      if (list) upsertEntry(list, ev.entry);
      return {};
    }
    case 'shell_output': {
      const e = s.transcripts[ev.task_id]?.findLast((x) => x.seq === ev.seq);
      if (e?.type === 'shell_run') applyShellChunk(e, ev);
      return {};
    }
    case 'background_output': {
      if (!isHeld(s, ev.task_id)) return {};
      const k = bgKey(ev.task_id, ev.id);
      s.bgOutput[k] = applyBgChunk(s.bgOutput[k], ev);
      return {};
    }
    case 'messages_withdrawn':
      return {}; // the entries themselves arrive as transcript_appended (withdrawn: true)
    case 'permission_requested':
      s.permissions[ev.permission.id] = ev.permission;
      return { refetchInbox: true };
    case 'permission_resolved': {
      delete s.permissions[ev.permission_id];
      const list = s.transcripts[ev.task_id];
      if (list) {
        for (const e of list) {
          if (e.type === 'permission_prompt' && e.permission_id === ev.permission_id) {
            e.decision = ev.decision;
          }
        }
      }
      return { refetchInbox: true };
    }
    case 'turn_snapshotted': {
      if (isHeld(s, ev.task_id)) {
        s.turns[ev.task_id] ??= [];
        const list = s.turns[ev.task_id];
        upsertBy(list, ev.turn, (t) => t.n === ev.turn.n);
        list.sort((a, b) => a.n - b.n);
      }
      const t = s.tasks[ev.task_id];
      if (t && t.turn_count < ev.turn.n) t.turn_count = ev.turn.n;
      s.diffVersion[ev.task_id] = (s.diffVersion[ev.task_id] ?? 0) + 1;
      return {};
    }
    case 'diff_changed':
      s.diffVersion[ev.task_id] = (s.diffVersion[ev.task_id] ?? 0) + 1;
      return {};
    case 'inbox_changed':
      return { refetchInbox: true };
    case 'repo_updated': {
      const was = s.repos.find((r) => r.id === ev.repo.id)?.clone?.state;
      upsertBy(s.repos, ev.repo, (r) => r.id === ev.repo.id);
      if (was === 'cloning' && !ev.repo.clone) return { repoReady: ev.repo };
      if (was === 'cloning' && ev.repo.clone?.state === 'failed') return { repoFailed: ev.repo };
      return {};
    }
    case 'repo_clone_progress': {
      const r = s.repos.find((x) => x.id === ev.repo_id);
      if (r) r.clone = ev.clone;
      return {};
    }
    case 'repo_removed':
      s.repos = s.repos.filter((r) => r.id !== ev.repo_id);
      return {};
    case 'pr_updated': {
      const k = prKey(ev.pr);
      s.prs[k] = ev.pr;
      const d = s.prDetail[k];
      if (d) s.prDetail[k] = { ...d, ...ev.pr };
      return {};
    }
    case 'forge_status':
      upsertBy(s.forge, ev.status, (f) => f.id === ev.status.id);
      return {};
    case 'forge_removed': {
      // Removed from the config: its status, mirrored PRs (and so its `host:` suggestion) go.
      s.forge = s.forge.filter((f) => f.id !== ev.forge);
      for (const m of [s.prs, s.prDetail] as Record<string, { forge: string }>[]) {
        for (const k of Object.keys(m)) if (m[k].forge === ev.forge) delete m[k];
      }
      return { refetchInbox: true };
    }
    case 'drain_status':
      s.drain = ev.status;
      return {};
    case 'bazel_pool':
      s.bazelPool = ev.status;
      return {};
    case 'builds':
      s.builds = ev.status;
      return {};
    case 'codex_auth':
      s.codexAuth = ev.status;
      return {};
    case 'claude_auth':
      s.claudeAuth = ev.status;
      return {};
    case 'key_status':
      upsertBy(s.keys, ev.key, (k) => k.key_file === ev.key.key_file);
      return {};
    case 'plan_limits':
      // A turn just reported: show the windows now, and refresh the cost beside them.
      s.usage = {
        days: s.usage?.days ?? [],
        total: s.usage?.total ?? { input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cache_creation_tokens: 0, cost_usd: 0 },
        limits: s.usage?.limits,
        vendor_limits: s.usage?.vendor_limits,
      };
      // Each vendor has its own snapshot (an older daemon sends no vendor: claude's).
      if (ev.vendor && ev.vendor !== 'anthropic') s.usage.vendor_limits = { ...s.usage.vendor_limits, [ev.vendor]: ev.limits };
      else s.usage.limits = ev.limits;
      return { refetchUsage: true };
    case 'rule_fired':
      s.firings = [ev.firing, ...s.firings.filter((f) => f.id !== ev.firing.id)].slice(0, 100);
      return { refetchRules: true };
    case 'notification':
      // Side effect only (desktop notification); see app.svelte.ts.
      return {};
    case 'report_item':
      upsertReportItem(s, ev.item);
      return {};
    case 'comment_created':
    case 'comment_updated': {
      if (!isHeld(s, ev.comment.task_id)) return {};
      // A comment is never unsent: a late `comment_created` (pending) must not undo the optimistic or
      // already-applied "sent" state of a comment sent right after it was created.
      const cur = s.comments[ev.comment.task_id]?.find((c) => c.id === ev.comment.id);
      if (cur?.status === 'sent' && ev.comment.status === 'pending') return {};
      upsertComment(s, ev.comment);
      return {};
    }
    case 'comment_deleted': {
      const list = s.comments[ev.task_id];
      if (list) s.comments[ev.task_id] = list.filter((c) => c.id !== ev.comment_id);
      return {};
    }
    case 'comments_sent':
      if (isHeld(s, ev.task_id)) for (const c of ev.comments) upsertComment(s, c);
      return {};
  }
}
