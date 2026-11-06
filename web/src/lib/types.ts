// Wire types mirroring docs/api.md (snake_case JSON, exactly as served).

export type Turn = 'me' | 'agent' | 'others' | 'nobody';
export type AgentState =
  | 'running'
  | 'waiting_permission'
  | 'waiting_input'
  | 'idle'
  | 'errored'
  | 'stopped';
export type AgentStatus = 'needs_input' | 'done' | 'blocked';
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

export interface TaskView {
  id: string;
  title: string;
  repo_id: string;
  slot_id: string | null;
  branch: string | null;
  kind: TaskKind;
  base_commit: string | null;
  pr_number: number | null;
  created_at: string;
  updated_at: string;
  done_at: string | null;
  /** Set when a done task is archived (hidden from lists by default). */
  archived_at?: string | null;
  seen_turn: number | null;
  turn: Turn;
  agent_state: AgentState | null;
  /** The agent's own end-of-turn verdict (`orch-status:` line); cleared when a new turn starts. */
  agent_status?: AgentStatus | null;
  agent_status_reason?: string | null;
  pending_permissions: number;
  turn_count: number;
  repo_name: string | null;
  slot_name: string | null;
  waiting_since: string | null;
  /** Running (and recently finished) subagents / background tasks. */
  activity?: SubWorkActivity;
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
export type TranscriptEntry = EntryBase &
  (
    | { type: 'user_message'; text: string; queued: boolean; withdrawn?: boolean; steered?: boolean }
    | { type: 'assistant_text'; message_id: string; text: string; partial: boolean }
    | { type: 'thinking'; text: string; partial: boolean; duration_ms?: number }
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
  );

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
  | 'draft'
  | 'pr_activity'
  | 'review_request'
  | 'watching';

export type InboxGroup = 'agent_needs_me' | 'drafts_to_approve' | 'my_prs' | 'review_requests' | 'watching';
export type InboxReason =
  | 'changes_requested'
  | 'ci_failed'
  | 'approved'
  | 'activity'
  | 'review_requested'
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
  // M4: set for draft items (kind 'draft').
  draft_id?: string | null;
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
  | 'ready_to_merge' | 'approved' | 'ci_pending';
export interface PrSignals {
  labels: string[];
  mergeable: boolean | null;
  mergeable_state: string | null;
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
  repo_id: string | null;
  author_tags: PersonTag[];
  group: 'my_prs' | 'review_requests' | 'watching' | null;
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
}

export interface IgnoringEntry {
  pr: PrView;
  requested_since: string;
  age_secs: number;
}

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

export interface TurnRecord {
  n: number;
  task_id: string;
  session_id: string | null;
  snapshot_ref: string | null;
  summary: string | null;
  files_touched: string[];
  usage: Usage;
  created_at: string;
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
  stats: { files: number; additions: number; deletions: number };
  files: DiffFile[];
  /** The task works at the clone root and has not entered a worktree yet. */
  no_worktree?: boolean;
}

export interface UsageResponse {
  days: Array<Usage & { date: string; sessions: number }>;
  total: Usage;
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
}

export interface NewComment {
  anchor: CommentAnchor;
  quote: string[];
  body: string;
  reply_to?: string | null;
}

export interface SendCommentsResult {
  message_text: string;
  comment_ids: string[];
  queued: boolean;
  entry: TranscriptEntry;
}

// ---------- M4: drafts and rules (docs/api-m4.md) ----------

export type DraftKind = 'review' | 'reply' | 'push' | 'open_pr' | 'reset_slot';
export type DraftStatus = 'pending' | 'approving' | 'approved' | 'discarded';
export type ReviewVerdict = 'comment' | 'approve' | 'request_changes';

export interface DraftComment {
  path: string;
  line: number;
  side: 'left' | 'right';
  body: string;
}
export interface ReviewPayload {
  event: ReviewVerdict;
  body: string;
  comments: DraftComment[];
  commit_id: string | null;
}
export interface ReplyPayload {
  body: string;
  in_reply_to: number | null;
}
export interface PushPayload {
  branch: string;
  remote: string;
  base: string;
  head_sha: string;
  ahead: number;
  commits: Array<{ sha: string; subject: string }>;
  files: Array<{ path: string; additions: number; deletions: number }>;
  additions: number;
  deletions: number;
}
export interface OpenPrPayload {
  owner: string;
  repo: string;
  title: string;
  body: string;
  head: string;
  base: string;
  draft: boolean;
}

export interface ResetSlotPayload {
  repo_id: string;
  slot_id: string;
  slot_name: string;
  branch: string | null;
  head: string | null;
  uncommitted: string[];
  unpushed: string[];
  summary: string;
}

interface DraftBase {
  id: string;
  status: DraftStatus;
  rev: number;
  task_id: string | null;
  pr: PrRef | null;
  title: string;
  source: 'agent' | 'rule' | 'user';
  rule: string | null;
  created_at: string;
  updated_at: string;
  decided_at: string | null;
  error: string | null;
  result: Record<string, unknown> | null;
}
export type Draft = DraftBase &
  (
    | { kind: 'review'; payload: ReviewPayload }
    | { kind: 'reply'; payload: ReplyPayload }
    | { kind: 'push'; payload: PushPayload }
    | { kind: 'open_pr'; payload: OpenPrPayload }
    | { kind: 'reset_slot'; payload: ResetSlotPayload }
  );

/** Fields accepted by `PATCH /api/drafts/:id`. */
export interface DraftPatch {
  rev?: number;
  title?: string;
  body?: string;
  event?: ReviewVerdict;
  comments?: DraftComment[];
  commit_id?: string;
  base?: string;
  draft?: boolean;
}

export type FiringOutcome =
  | 'fired' | 'skipped_rate_limit' | 'skipped_dedupe' | 'skipped_capacity' | 'skipped_no_repo'
  | 'skipped_existing_task' | 'skipped_no_task' | 'failed';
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
export interface RulesStatus {
  path: string;
  loaded_at: string | null;
  rule_count: number;
  error: string | null;
}

export type OrchEvent =
  | { type: 'hello'; version: string }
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
  | { type: 'messages_withdrawn'; task_id: string; restored: Array<{ seq: number; text: string }>; reason: 'interrupt' | 'withdraw' | 'session_ended' }
  | { type: 'permission_requested'; permission: PendingPermission }
  | { type: 'permission_resolved'; permission_id: string; task_id: string; decision: Decision }
  | { type: 'turn_snapshotted'; task_id: string; turn: TurnRecord }
  | { type: 'diff_changed'; task_id: string }
  | { type: 'inbox_changed' }
  | { type: 'pr_updated'; pr: PrView }
  | { type: 'forge_status'; status: ForgeStatus }
  | { type: 'repo_updated'; repo: Repo }
  | { type: 'draft_created'; draft: Draft }
  | { type: 'draft_updated'; draft: Draft }
  | { type: 'rule_fired'; firing: RuleFiring }
  | { type: 'notification'; kind: string; title: string; body: string; route: string; priority: number }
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
  drafts_removed: number;
  drafts_kept: number;
  snapshot_refs: number;
  branch: { name: string | null; action: 'none' | 'deleted' | 'kept'; reason: string | null };
  audit_kept: boolean;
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
