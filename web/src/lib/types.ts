// Wire types mirroring docs/api.md (snake_case JSON, exactly as served).

export type Turn = 'me' | 'agent' | 'others' | 'nobody';
export type AgentState =
  | 'running'
  | 'waiting_permission'
  | 'waiting_input'
  | 'idle'
  | 'errored'
  | 'stopped';
export type AgentStatus = 'needs_input' | 'done' | 'blocked' | 'waiting' | 'idle';
/** Where a task stands: the one status the daemon derives (`TaskStatus::derive`, docs/api.md "Task status"). */
export type TaskStatus =
  | 'archived' | 'done' | 'starting' | 'needs_approval' | 'running' | 'waiting_on_ci'
  | 'needs_input' | 'blocked' | 'errored' | 'merged' | 'waiting'
  | 'your_verdict' | 'waiting_on_author' | 'review_submitted'
  | 'unpushed' | 'no_pr' | 'in_review' | 'queued' | 'conflicts' | 'ci_failed' | 'changes_requested' | 'approved' | 'ready'
  | 'idle' | 'stopped' | 'new';
export type TaskKind = 'work' | 'review' | 'triage' | 'scratch';
export type SlotState = 'free' | 'leased' | 'dirty';
export type Decision = 'allow' | 'deny';

export interface Repo {
  id: string;
  name: string;
  full_name: string | null;
  root_path: string;
  bare_path: string;
  remote_url: string;
  default_branch: string;
  forge_id: string | null;
  pool_size: number;
  created_at: string;
  /** Present while the bare clone + pool is being made in the background, or when it failed. */
  clone?: RepoClone | null;
}

export interface RepoClone {
  state: 'cloning' | 'failed';
  phase?: 'clone' | 'fetch' | 'worktrees' | null;
  /** git's progress label ("Receiving objects", "worktree 01"). */
  message?: string | null;
  /** 0..100 within the current step. */
  percent?: number | null;
  error?: string | null;
  started_at: string;
}

export interface Slot {
  id: string;
  repo_id: string;
  name: string;
  path: string;
  state: SlotState;
  leased_task: string | null;
  last_reset: string | null;
}

/** A subagent or background task of the task's live session (docs/api.md `SubWork`). */
export type SubWorkStatus = 'running' | 'done' | 'failed' | 'stopped';
export interface SubWork {
  /** The `tool_use_id` that started it. */
  id: string;
  label: string;
  /** Subagent type, or the background command. */
  detail?: string | null;
  backgrounded: boolean;
  status: SubWorkStatus;
  started_at: string;
  ended_at?: string | null;
  tool_uses: number;
  current_tool?: string | null;
}
export interface SubWorkActivity {
  subagents: SubWork[];
  background: SubWork[];
}

/** `worktree`: leasing a slot / checking out the PR head; `agent`: spawning the session. */
export type StartPhase = 'clone' | 'worktree' | 'agent';

export interface TaskView {
  id: string;
  title: string;
  repo_id: string;
  slot_id: string | null;
  branch: string | null;
  kind: TaskKind;
  base_commit: string | null;
  /** The branch the diff is against when picked; absent = the PR's base / the default branch. */
  base_branch?: string | null;
  /** The task this one is grouped under (the task that spawned it, or one it was moved under). */
  parent_id?: string | null;
  /** The linked PR's number, in `pr_repo` when set, else in the task's repo. */
  pr_number: number | null;
  /** `owner/name` when the linked PR is not in the task's own repo (the upstream of a fork). */
  pr_repo?: string;
  created_at: string;
  updated_at: string;
  done_at: string | null;
  /** Set when a done task is archived (hidden from lists by default). */
  archived_at?: string | null;
  seen_turn: number | null;
  turn: Turn;
  agent_state: AgentState | null;
  /** The agent's own end-of-turn verdict (`orochi-status:` line); cleared when a new turn starts. */
  agent_status?: AgentStatus | null;
  agent_status_reason?: string | null;
  /** Where the task stands; clients render this and nothing else. */
  status: TaskStatus;
  pending_permissions: number;
  turn_count: number;
  repo_name: string | null;
  slot_name: string | null;
  waiting_since: string | null;
  /** Running (and recently finished) subagents / background tasks. */
  activity?: SubWorkActivity;
  /** Harness the task's sessions run under (derived from its model) and what it supports. */
  harness?: string;
  capabilities?: import('./taskSettings').HarnessCapabilities;
  /** Set while the first session is being prepared; omitted otherwise (docs/api.md). */
  /** What the running agent is blocked on: `ci` while it waits in the ci_status tool. */
  waiting_on?: 'ci' | null;
  /** A usage limit stopped the turn: when orochi next checks for the reset and resumes it (docs/api.md). */
  limit_resume_at?: string | null;
  /** The task's own auto-resume override (omitted = the config default). */
  auto_resume?: boolean;
  /** Effective: continue a turn a usage limit stopped once the window resets. */
  auto_resume_on_limit?: boolean;
  starting?: StartPhase | null;
  // M3 (docs/api-m3.md)
  snoozed_until: string | null;
  snooze_until_activity: boolean;
  // Per-task Claude settings (docs/api.md): own overrides + what the task effectively runs with.
  permission_mode?: string | null;
  model?: string | null;
  effort?: string | null;
  effective?: import('./taskSettings').EffectiveSettings | null;
  /** Context fill and spend (docs/api.md). */
  usage?: TaskUsage;
}

export interface TaskUsage {
  /** Prompt size of the latest assistant message; null before the first reply. */
  context_tokens: number | null;
  context_window: number | null;
  /** True when the window is a guess (the harness never reported it). */
  context_window_assumed: boolean;
  /** 0-100+, one decimal. */
  context_pct: number | null;
  cost_usd: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
}

export type SystemLevel = 'info' | 'warning' | 'error';

interface EntryBase {
  seq: number;
  task_id: string;
  session_id: string | null;
  ts: string;
}
/** An uploaded file (image, PDF, anything) attached to a user message (`POST /api/tasks/:id/attachments`). */
export interface AttachmentRef {
  id: string;
  media_type: string;
  size: number;
  /** Original file name; absent for pasted images. */
  name?: string;
}
export type TranscriptEntry = EntryBase &
  (
    | {
        type: 'user_message';
        text: string;
        queued: boolean;
        withdrawn?: boolean;
        steered?: boolean;
        attachments?: AttachmentRef[];
        /** Parts of `text` pasted as large blocks (code point ranges); shown collapsed. */
        pasted?: Array<{ start: number; len: number }>;
        /** Set when orochi wrote the message to the agent itself: shown as one quiet line. */
        notice?: Notice;
        /** Set when another task's agent sent it (`message_task`); `text` starts with a header for the agent. */
        from_task?: { task_id: string; title: string; /** The sender was untrusted: not the user's direction. */ untrusted?: boolean };
        /** Sent `at_reset`: while queued, held until this time (the usage window's reset). */
        deliver_at?: string;
      }
    | { type: 'assistant_text'; message_id: string; text: string; partial: boolean }
    | { type: 'thinking'; text: string; partial: boolean; duration_ms?: number }
    /** A whole text (or thinking) block a subagent wrote; shown with the subagent, never in the main reply. */
    | { type: 'subagent_text'; parent_tool_use_id: string; text: string; thinking?: boolean }
    | { type: 'tool_use'; tool_use_id: string; name: string; input: unknown; parent_tool_use_id?: string | null }
    | { type: 'tool_result'; tool_use_id: string; ok: boolean; summary: string; parent_tool_use_id?: string | null }
    | {
        type: 'permission_prompt';
        permission_id: string;
        tool: string;
        input: unknown;
        decision: Decision | null;
      }
    | { type: 'system'; level: SystemLevel; text: string }
    /** The turn's status, added by the daemon as the turn ends (from the reply's status line). */
    | { type: 'agent_status'; status: AgentStatus; reason?: string }
    | {
        /** A `!` command the user ran in the worktree; the agent never sees it (docs/api.md). */
        type: 'shell_run';
        run_id: string;
        command: string;
        cwd: string;
        status: 'running' | 'exited' | 'killed' | 'timed_out';
        started_at: string;
        finished_at: string | null;
        exit_code: number | null;
        signal: number | null;
        /** stdout+stderr interleaved, capped (head + `… N bytes omitted …` + tail). */
        output: string;
        output_bytes: number;
        omitted_bytes: number;
      }
    | {
        /**
         * The conversation went back to before user message `from_seq`: entries `from_seq..=to_seq` are no longer
         * part of the agent's conversation (shown collapsed; they can be forked from). `turn` = the turn gone back
         * to (0 = the start); `code` = the files were restored too.
         */
        type: 'rewind';
        from_seq: number;
        to_seq: number;
        turn: number;
        code: boolean;
      }
  );

/** A message handed back to the message box (interrupt, withdraw, rewind, fork). */
export interface RestoredMessage {
  seq: number;
  text: string;
  attachments?: AttachmentRef[];
}

/** What a rewind restores (`POST /api/tasks/:id/rewind`). */
export type RewindRestore = 'both' | 'conversation' | 'code';

export interface PendingPermission {
  id: string;
  task_id: string;
  session_id: string;
  tool: string;
  input: unknown;
  requested_at: string;
}

export type InboxKind =
  | 'permission'
  | 'turn_finished'
  | 'error'
  | 'pr_activity'
  | 'review_request'
  | 'watching';

export type InboxGroup = 'agent_needs_me' | 'my_prs' | 'review_requests' | 'team_review_requests' | 'watching';
export type InboxReason =
  | 'changes_requested'
  | 'ci_failed'
  | 'conflicts'
  | 'approved'
  | 'activity'
  | 'review_requested'
  | 'team_review_requested'
  | 'new_activity';

export interface InboxItem {
  id: string;
  kind: InboxKind;
  task_id: string | null;
  permission_id: string | null;
  title: string;
  since: string;
  snoozed_until: string | null;
  // M3: always sent by the daemon; optional so older payloads still type-check.
  group?: InboxGroup;
  pr?: PrRef | null;
  author?: string | null;
  author_tags?: PersonTag[];
  reason?: InboxReason | null;
  /** `team_review_requests` items: the PR author shares a team with me ("From your teammates"). */
  from_teammate?: boolean;
  /** `team_review_requests` items: the requested teams that are mine. */
  teams?: string[];
  /** PR items: the PR is a draft (hidden unless the filter has `is:draft`). Omitted when false. */
  draft?: boolean;
}

// ---------- M3: PR inbox (docs/api-m3.md) ----------

export interface PrRef {
  forge: string;
  owner: string;
  repo: string;
  number: number;
}
export type PersonTag = 'watch' | 'mute' | 'priority';
export type PrRole = 'author' | 'reviewer' | 'mentioned' | 'watching';
export type PrState = 'open' | 'closed' | 'merged';
export type ReviewState = 'none' | 'approved' | 'changes_requested';
export type CiState = 'none' | 'pending' | 'success' | 'failure';

/** Why a PR is worth a look; chips on inbox rows (docs/api-inbox.md). Priority order. */
export type PrReason =
  | 'changes_requested' | 'ci_failed' | 'review_requested' | 'new_comments' | 'conflicts'
  | 'ready_to_merge' | 'merge_queued' | 'approved' | 'ci_pending';
export interface PrSignals {
  labels: string[];
  mergeable: boolean | null;
  mergeable_state: string | null;
  merge_queued?: boolean;
  checks_total: number;
  checks_passed: number;
  checks_failed: number;
  checks_pending: number;
  failed_checks: string[];
  approvals: string[];
  changes_requested_by: string[];
  open_threads: number;
  comment_count: number;
  new_comments: number;
  additions: number;
  deletions: number;
  changed_files: number;
  reasons: PrReason[];
}

export interface PrView extends PrRef {
  title: string;
  author: string;
  my_role: PrRole;
  state: PrState;
  draft: boolean;
  review_state: ReviewState;
  ci_state: CiState;
  review_requested: boolean;
  html_url: string;
  head_sha: string;
  head_ref: string;
  base_ref: string;
  last_activity: string;
  attention_since: string | null;
  last_seen: string | null;
  snoozed_until: string | null;
  snooze_until_activity: boolean;
  /** Kept and polled until then although no search may match it (docs/api-m3.md, "Watching a PR"). */
  watch_until?: string | null;
  watch_reason?: 'manual' | 'team_reviewed' | null;
  repo_id: string | null;
  author_tags: PersonTag[];
  group: 'my_prs' | 'review_requests' | 'team_review_requests' | 'watching' | null;
  /** Slugs of the teams a review is requested from (not narrowed to my teams). */
  requested_teams?: string[];
  /** The requested teams that are mine (all of them while membership is unknown). */
  my_requested_teams?: string[];
  unseen: boolean;
  snoozed: boolean;
  task_ids: string[];
  /** Derived facts for list rows. Absent only from daemons older than docs/api-inbox.md. */
  signals?: PrSignals;
}

export type PrReviewState = 'approved' | 'changes_requested' | 'commented' | 'dismissed' | 'pending';
export interface PrReview {
  id: number;
  author: string;
  state: PrReviewState;
  body: string;
  submitted_at: string | null;
  commit_id: string | null;
}
export interface PrThreadComment {
  id: number;
  author: string;
  body: string;
  created_at: string;
  review_id?: number | null;
}
export interface PrThread {
  id: string;
  path: string;
  line: number | null;
  is_resolved: boolean;
  is_outdated: boolean;
  comments: PrThreadComment[];
}
export interface PrCheckItem {
  name: string;
  status: 'failed' | 'pending' | 'passed' | 'skipped';
  /** Raw forge conclusion/state: failure, timed_out, in_progress, ... */
  detail: string;
  url: string | null;
}
export interface PrChecks {
  total: number;
  passed: number;
  failed: number;
  pending: number;
  conclusion: CiState;
  failed_names: string[];
  /** Every check, failures first (absent in details stored by older daemons). */
  items?: PrCheckItem[];
}
export interface PrDetail {
  pr: { owner: string; repo: string; number: number };
  title: string;
  body: string;
  author: string;
  state: PrState;
  draft: boolean;
  mergeable: boolean | null;
  mergeable_state: string | null;
  merge_queued?: boolean;
  head_sha: string;
  head_ref: string;
  base_ref: string;
  updated_at: string;
  html_url: string;
  requested_reviewers: string[];
  requested_teams: string[];
  labels?: string[];
  additions?: number;
  deletions?: number;
  changed_files?: number;
  reviews: PrReview[];
  threads: PrThread[];
  comments: Array<{ id: number; author: string; body: string; created_at: string }>;
  checks: PrChecks;
}
/** `GET /api/prs/:forge/:owner/:repo/:number/diff` */
export interface PrDiffResponse {
  forge: string;
  owner: string;
  repo: string;
  number: number;
  head_sha: string;
  base_ref: string;
  head_ref: string;
  stats: { files: number; additions: number; deletions: number };
  /** More than 300 files: only the first 300 are in `files`. */
  truncated: boolean;
  files: DiffFile[];
}
export interface PrEvent {
  id: number;
  at: string;
  kind: string;
  event: Record<string, unknown>;
}
export interface PrDetailView extends PrView {
  detail: PrDetail;
  events: PrEvent[];
}

export interface Person {
  login: string;
  tags: PersonTag[];
}

/** One of my teams with its members (`GET /api/teams`; docs/api-m3.md). */
export interface Team {
  forge: string;
  org: string;
  slug: string;
  /** Lowercased logins, excluding me; empty when unknown or the team is huge. */
  members: string[];
}

export type OctobotCause = 'config' | 'unreachable' | 'ended';

export interface OctobotStatus {
  /** `locked`: `key_file` is encrypted and waits for its passphrase (`POST /api/forge/octobot/unlock`). */
  state: 'disabled' | 'locked' | 'connecting' | 'connected' | 'disconnected';
  endpoint: string;
  /** The configured `key_file`, when the stream signs with one. */
  key_file?: string;
  since: string | null;
  last_error: string | null;
  /** Why the stream is down; `config` needs fixing by the user. */
  last_cause: OctobotCause | null;
  retry_at: string | null;
  last_change_at: string | null;
  changes_received: number;
}

/** A remote `claude auth login` on the daemon host (`POST /api/claude/auth/login`). */
export interface ClaudeLoginFlow {
  id: string;
  state: 'starting' | 'awaiting_code' | 'verifying' | 'succeeded' | 'failed';
  /** Open in any browser; the page it ends on shows the code to paste back. */
  url?: string | null;
  /** `claude`'s last words (why it failed, or "Login successful."). */
  message?: string | null;
  console: boolean;
  started_at: string;
}

/** The daemon host's Claude Code login (`GET /api/claude/auth`, `claude_auth` event). */
export interface ClaudeAuthStatus {
  logged_in: boolean;
  auth_method?: string | null;
  email?: string | null;
  login_expires_at?: string | null;
  /** Past `login_expires_at`: sign in again. Agents may still work until a request is refused, so `logged_in` stays true. */
  expired?: boolean;
  checked_at?: string | null;
  /** `claude auth status` could not be run or parsed. */
  error?: string | null;
  /** Why a login `claude auth status` calls signed in is not usable: an agent's request was
   *  refused (claude's message). `logged_in` is false then. */
  rejected?: string | null;
  login?: ClaudeLoginFlow | null;
}

/** A ChatGPT sign-in on the daemon host (`POST /api/codex/auth/login`). */
export interface CodexLoginFlow {
  id: string;
  state: 'starting' | 'awaiting_sign_in' | 'succeeded' | 'failed';
  /** Open in a browser. */
  url?: string | null;
  /** The code to enter there (device-code sign-ins). */
  user_code?: string | null;
  message?: string | null;
  /** `device_code` (any browser) or `browser` (one on the host). */
  method: string;
  started_at: string;
}

/** The daemon host's Codex login (`GET /api/codex/auth`, `codex_auth` event). */
export interface CodexAuthStatus {
  /** `codex` was found on the host. */
  available: boolean;
  logged_in: boolean;
  auth_method?: string | null;
  email?: string | null;
  plan?: string | null;
  checked_at?: string | null;
  error?: string | null;
  login?: CodexLoginFlow | null;
}

/** The shared Bazel pool (`GET /api/bazel-pool`, `bazel_pool` event; docs/build-resources.md). */
export interface BazelPoolStatus {
  mode: 'off' | 'local' | 'remote';
  state: 'off' | 'not_installed' | 'idle' | 'starting' | 'running' | 'failed' | 'installing';
  /** The executor binary in use (local mode, when found). */
  executor?: string | null;
  /** What Bazel connects to. */
  endpoint?: string | null;
  slots: number;
  /** Repos whose `.orochi/repo.toml` enables the pool, by id. */
  repos: string[];
  message?: string | null;
  /** The executor version `orochi install` fetches. */
  install_version: string;
}

/** A build that asked the memory gate before starting (docs/build-resources.md, part 4). */
export interface BuildInfo {
  id: number;
  task_id?: string | null;
  /** `cargo`, `make`, `ninja` or `bazel`. */
  tool: string;
  /** The command line, shortened. */
  command: string;
  state: 'queued' | 'running' | 'paused';
  /** Memory of its process tree now. */
  memory_bytes: number;
  /** Expected peak, learned from earlier runs. */
  estimate_bytes?: number | null;
  queued_at: string;
  started_at?: string | null;
}

/** The memory gate (`GET /api/builds`, `builds` event). */
export interface BuildsStatus {
  enabled: boolean;
  builds: BuildInfo[];
  total_memory_bytes: number;
  available_memory_bytes: number;
  /** Held for what running builds are still expected to need (absent from older daemons). */
  reserved_memory_bytes?: number;
  /** Kept free besides (`[limits] gate_free_memory`). */
  keep_free_memory_bytes?: number;
  pressure: 'normal' | 'warn' | 'critical';
}

/** An ssh key the daemon holds (`GET /api/keys`, `key_status` event). */
export interface KeyStatus {
  /** The path as configured; the id for `POST /api/keys/unlock`. */
  key_file: string;
  /** `locked`: encrypted, waiting for its passphrase. */
  state: 'locked' | 'unlocked' | 'unusable';
  error?: string | null;
  /** OpenSSH public key line (also while locked). */
  public_key?: string | null;
  fingerprint?: string | null;
  /** `ssh_agent`, `octobot:<forge>`. */
  used_by: string[];
  since: string;
}

/** What a message orochi wrote to the agent itself is about (`user_message.notice`). */
export type Notice = 'restart_pending' | 'restart_cancelled' | 'restarted' | 'restart_stopped_work' | 'status_line_missing' | 'stop_hook_blocked' | 'subtask_stopped' | 'subtask_shared' | 'temp_dir_large';

/** Daemon draining state (`GET /api/drain`, `drain_status` event): a restart is pending. */
export interface DrainStatus {
  draining: boolean;
  since: string | null;
  reason?: string;
  /** Running subagents / background jobs the restart would kill. */
  running: number;
}

export interface ForgeStatus {
  id: string;
  kind: string;
  host: string;
  enabled: boolean;
  me: string | null;
  interval_secs: number;
  polling: boolean;
  last_poll_at: string | null;
  last_poll_ok: boolean | null;
  last_error: string | null;
  last_poll_ms: number | null;
  next_poll_at: string | null;
  rate_limit: { limit: number; remaining: number; reset: string | null } | null;
  pr_count: number;
  poll_errors: Array<{ pr: string; message: string }>;
  /** Octobot change-event stream; absent when the forge has none configured. */
  octobot?: OctobotStatus;
  /** API traffic and change-hint outcomes (absent from older daemons). */
  activity?: ForgeActivity;
}

/** `ForgeStatus.activity`: totals since daemon start plus sliding last-hour counts. */
export interface ForgeActivity {
  polls: number;
  polls_last_hour: number;
  refreshes: number;
  refreshes_last_hour: number;
  api_requests: number;
  api_requests_last_hour: number;
  /** Of `api_requests`, answered 304 Not Modified (free against the rate limit). */
  api_not_modified: number;
  hints: number;
  hints_coalesced: number;
  hints_ignored: number;
  hints_deferred: number;
  dirty_prs: number;
}

/** `GET /api/forge/events`: one row of the forge event log. `event.type` is the snake_case event type (same as `kind`). */
export interface ForgeEventItem {
  id: number;
  forge: string;
  owner: string;
  repo: string;
  number: number;
  kind: string;
  at: string;
  title: string | null;
  event: Record<string, unknown>;
}

export interface IgnoringEntry {
  pr: PrView;
  requested_since: string;
  age_secs: number;
}

/** `POST .../review-request/remove`: exactly one of the two. */
export type RemoveReviewRequestBody = { me: true } | { team: string };

export interface SnoozeBody {
  until?: string;
  until_activity?: boolean;
}

export interface Usage {
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_creation_tokens: number;
  cost_usd: number;
}

/** `GET /api/tasks/:id/branches`: a branch the task's worktree has had checked out, and its PR. */
export interface TaskBranch {
  branch: string;
  pr_number: number | null;
  pr_repo?: string;
  current: boolean;
  first_seen: string;
  last_seen: string;
  pr: { forge: string; owner: string; repo: string; number: number; title: string; state: PrState; draft: boolean; html_url: string } | null;
}

export interface TurnRecord {
  n: number;
  task_id: string;
  session_id: string | null;
  snapshot_ref: string | null;
  summary: string | null;
  files_touched: string[];
  usage: Usage;
  created_at: string;
  /** First line of the user message that started the turn (≤200 chars); absent when the agent started it. */
  prompt?: string | null;
  /** Diff stats of `turn:n-1` -> `turn:n`; absent for turns recorded before this existed. */
  stats?: DiffStats | null;
  /** The conversation was rewound past this turn (its snapshot is kept). */
  rewound?: boolean;
}

export interface DiffStats { files: number; additions: number; deletions: number }

/** `GET /api/tasks/:id/commits`: the task branch's commits (base..HEAD, oldest first). */
export interface CommitInfo {
  sha: string;
  short: string;
  /** First parent; null for a root commit. */
  parent: string | null;
  subject: string;
  author: string;
  committed_at: string;
  stats: DiffStats;
}
export interface CommitsResponse {
  base_commit: string;
  head_commit: string | null;
  commits: CommitInfo[];
  /** HEAD -> working tree, null when clean. */
  uncommitted: DiffStats | null;
}

export type FileStatus = 'added' | 'modified' | 'deleted' | 'renamed';
export type DiffLineKind = 'ctx' | 'add' | 'del';

export interface DiffLine {
  kind: DiffLineKind;
  old: number | null;
  new: number | null;
  text: string;
}
export interface DiffHunk {
  old_start: number;
  old_lines: number;
  new_start: number;
  new_lines: number;
  header: string;
  lines: DiffLine[];
}
export interface DiffFile {
  path: string;
  old_path: string | null;
  status: FileStatus;
  language: string | null;
  binary: boolean;
  additions: number;
  deletions: number;
  hunks: DiffHunk[];
}
export interface DiffResponse {
  task_id: string;
  from: string;
  to: string;
  from_commit: string;
  to_commit: string | null;
  stats: DiffStats;
  files: DiffFile[];
  /** The task works at the clone root and has not entered a worktree yet. */
  no_worktree?: boolean;
  /** The branch `base` is measured against, and where that came from. */
  base_branch?: string;
  base_source?: 'task' | 'pr' | 'default';
}

export interface LimitWindow {
  /** Fraction of the window used, 0..1. */
  utilization: number;
  resets_at: string;
  status: string;
  /** Length of the window in minutes, when the vendor reports it (codex does). */
  duration_mins?: number | null;
}

/** Subscription (Pro/Max) usage windows; account-wide (docs/api.md). */
export interface PlanLimits {
  five_hour: LimitWindow | null;
  seven_day: LimitWindow | null;
  /** Windows beyond the two slots, each with its own `duration_mins` (codex: all of them). */
  windows?: LimitWindow[];
  using_overage: boolean;
  updated_at: string;
}

export interface UsageResponse {
  days: Array<Usage & { date: string; sessions: number }>;
  total: Usage;
  /** Omitted until claude has reported limits. */
  limits?: PlanLimits;
  /** Other vendors' limits, keyed by vendor (`open_ai`: codex); only those that have reported. */
  vendor_limits?: Partial<Record<import('./taskSettings').Vendor, PlanLimits>>;
}

// ---------- M2: line comments (docs/api-m2.md) ----------

export type CommentStatus = 'pending' | 'sent' | 'resolved';
export type CommentSide = 'new' | 'old';

export interface CommentAnchor {
  /** Commit sha of the snapshot the lines were seen in, or "live". */
  snapshot: string;
  turn: number | null;
  path: string;
  start_line: number;
  end_line: number;
  side: CommentSide;
}

export type CommentAuthor = 'user' | 'agent';

export interface Comment {
  id: string;
  task_id: string;
  anchor: CommentAnchor;
  quote: string[];
  body: string;
  status: CommentStatus;
  reply_to: string | null;
  /** Who wrote it: the user, or the agent via the `comment_reply` MCP tool. */
  author: CommentAuthor;
  created_at: string;
  sent_at: string | null;
  sent_in_turn: number | null;
  outdated: boolean;
  lines_changed_since_sent: boolean;
  current_start_line: number | null;
  current_end_line: number | null;
  /** A comment on a report item (docs/report.md) instead of diff lines: the item's id. Its anchor is a
   * placeholder (path `""`) and its quote the item's title. Absent from older daemons. */
  report_item?: string | null;
  /** The user's emoji reactions (glyphs or `:shortcode:`s), in the order added. Never sent to the agent. */
  reactions?: string[];
}

// ---------- Task report (docs/report.md) ----------
export type ReportKind = 'review' | 'decision' | 'follow_up';
export type ReportStatus = 'fixed' | 'declined' | 'proposed' | 'assumed' | 'settled' | 'superseded' | 'open' | 'done' | 'dismissed';
export type ReportChoice = 'accept' | 'fix' | 'decline' | 'change';

export interface ReportResponse {
  choice: ReportChoice;
  note: string | null;
  at: string;
  /** null while pending (not sent to the agent yet). */
  sent_at: string | null;
}

export interface ReportItem {
  id: string;
  task_id: string;
  kind: ReportKind;
  status: ReportStatus;
  title: string;
  detail: string | null;
  /** review only. */
  severity: 'important' | 'minor' | null;
  /** `path`, `path:line` or `path:start-end`. */
  refs: string[];
  superseded_by: string | null;
  /** A linked row: the parent's read-only copy of a subtask's item. */
  source: { task_id: string; item_id: string; title: string } | null;
  response: ReportResponse | null;
  created_at: string;
  updated_at: string;
}

export interface SendReportResult {
  message_text: string;
  item_ids: string[];
  queued: boolean;
}

/** A comment on diff lines (`anchor` + `quote`) or on a report item (`report_item`). */
export type NewComment = ({ anchor: CommentAnchor; quote: string[]; report_item?: never } | { report_item: string; anchor?: never; quote?: never }) & {
  body: string;
  reply_to?: string | null;
};

export interface SendCommentsResult {
  message_text: string;
  comment_ids: string[];
  queued: boolean;
  entry: TranscriptEntry;
}

// ---------- M4: rules (docs/api-m4.md) ----------

export type FiringOutcome =
  | 'fired' | 'skipped_rate_limit' | 'skipped_dedupe' | 'skipped_capacity' | 'skipped_no_repo'
  | 'skipped_existing_task' | 'skipped_no_task' | 'skipped_branch_in_use' | 'failed';
export interface RuleFiring {
  id: number;
  rule: string;
  event: string;
  pr: PrRef | null;
  head_sha: string | null;
  outcome: FiringOutcome;
  action: string;
  task_id: string | null;
  detail: string;
  at: string;
}
export interface RuleView {
  name: string;
  enabled: boolean;
  file_enabled: boolean;
  overridden: boolean;
  on: string;
  when: Record<string, unknown>;
  do: Record<string, unknown>;
  max_per_hour: number;
  /** Quiet seconds before a matching event acts (0 = at once). */
  debounce_secs?: number;
  /** Built in from `[pr_commands]` in config.toml, not from rules.toml. */
  builtin?: boolean;
  error: string | null;
  warnings: string[];
  fired_last_hour: number;
  last_fired_at: string | null;
}
/** `GET /api/config/pr_commands` (docs/api.md). */
export type PrCommandKey = 'review' | 're_review' | 'respond' | 'ci_finished' | 'conflicts';
export type PrCommands = Record<PrCommandKey, string> & {
  defaults: Record<PrCommandKey, string>;
  /** The config file a save edits; null when the daemon has none. */
  path: string | null;
};

export interface RulesStatus {
  path: string;
  loaded_at: string | null;
  rule_count: number;
  error: string | null;
}

export type OrochiEvent =
  | { type: 'hello'; version: string; web_build?: string }
  | { type: 'task_updated'; task: TaskView }
  | { type: 'task_removed'; task_id: string }
  | {
      type: 'session_state_changed';
      task_id: string;
      session_id: string;
      state: AgentState;
      turn: Turn;
    }
  | { type: 'transcript_appended'; entry: TranscriptEntry }
  | { type: 'shell_output'; task_id: string; seq: number; run_id: string; offset: number; data: string; output_bytes: number }
  /** Live output of a running background job (`id` = its tool_use_id), read from the file claude names. */
  | { type: 'background_output'; task_id: string; id: string; offset: number; data: string; output_bytes: number }
  | { type: 'messages_withdrawn'; task_id: string; restored: Array<{ seq: number; text: string; attachments?: AttachmentRef[] }>; reason: 'interrupt' | 'withdraw' | 'session_ended' }
  | { type: 'permission_requested'; permission: PendingPermission }
  | { type: 'permission_resolved'; permission_id: string; task_id: string; decision: Decision }
  | { type: 'turn_snapshotted'; task_id: string; turn: TurnRecord }
  | { type: 'diff_changed'; task_id: string }
  | { type: 'inbox_changed' }
  | { type: 'pr_updated'; pr: PrView }
  | { type: 'forge_status'; status: ForgeStatus }
  | { type: 'forge_removed'; forge: string }
  | { type: 'drain_status'; status: DrainStatus }
  | { type: 'claude_auth'; status: ClaudeAuthStatus }
  | { type: 'codex_auth'; status: CodexAuthStatus }
  | { type: 'bazel_pool'; status: BazelPoolStatus }
  | { type: 'builds'; status: BuildsStatus }
  | { type: 'key_status'; key: KeyStatus }
  | { type: 'plan_limits'; limits: PlanLimits; vendor?: import('./taskSettings').Vendor }
  | { type: 'repo_updated'; repo: Repo }
  | { type: 'repo_clone_progress'; repo_id: string; clone: RepoClone }
  | { type: 'repo_removed'; repo_id: string }
  | { type: 'rule_fired'; firing: RuleFiring }
  | { type: 'notification'; kind: string; title: string; body: string; route: string; priority: number }
  | { type: 'report_item'; item: ReportItem }
  | { type: 'comment_created'; comment: Comment }
  | { type: 'comment_updated'; comment: Comment }
  | { type: 'comment_deleted'; task_id: string; comment_id: string }
  | {
      type: 'comments_sent';
      task_id: string;
      comment_ids: string[];
      comments: Comment[];
      message_text: string;
      queued: boolean;
    };

/** `DELETE /api/tasks/:id[?dry_run=true]` response (docs/api.md "Archive and delete"). */
export interface TaskDeleteSummary {
  task_id: string;
  title: string;
  dry_run: boolean;
  sessions: number;
  turns: number;
  transcript_entries: number;
  comments: number;
  permissions: number;
  snapshot_refs: number;
  branch: { name: string | null; action: 'none' | 'deleted' | 'kept'; reason: string | null };
  audit_kept: boolean;
}

/** `POST /api/worktrees/prune[?dry_run=true]` response (docs/api.md). */
export interface WorktreePrune {
  dry_run: boolean;
  bytes: number;
  repos: Array<{ repo_id: string; name: string; slots: string[]; trash: number; bytes: number }>;
}

/** `GET /api/tasks/:id/completions`: what can follow a `/` at the start of a message. */
export interface CompletionItem {
  name: string;
  description?: string;
}
export interface Completions {
  skills: CompletionItem[];
  commands: CompletionItem[];
  /** `session`: this task's init; `repo`: another session in the repo; `scan`: names read from .claude dirs. */
  source: 'session' | 'repo' | 'scan';
}
