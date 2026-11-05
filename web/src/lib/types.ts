// Wire types mirroring docs/api.md (snake_case JSON, exactly as served).

export type Turn = 'me' | 'agent' | 'others' | 'nobody';
export type AgentState =
  | 'running'
  | 'waiting_permission'
  | 'waiting_input'
  | 'idle'
  | 'errored'
  | 'stopped';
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
  seen_turn: number | null;
  turn: Turn;
  agent_state: AgentState | null;
  pending_permissions: number;
  turn_count: number;
  repo_name: string | null;
  slot_name: string | null;
  waiting_since: string | null;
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
    | { type: 'user_message'; text: string; queued: boolean }
    | { type: 'assistant_text'; message_id: string; text: string; partial: boolean }
    | { type: 'tool_use'; tool_use_id: string; name: string; input: unknown }
    | { type: 'tool_result'; tool_use_id: string; ok: boolean; summary: string }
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

export interface InboxItem {
  id: string;
  kind: InboxKind;
  task_id: string | null;
  permission_id: string | null;
  title: string;
  since: string;
  snoozed_until: string | null;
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

export interface Comment {
  id: string;
  task_id: string;
  anchor: CommentAnchor;
  quote: string[];
  body: string;
  status: CommentStatus;
  reply_to: string | null;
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
  | { type: 'permission_requested'; permission: PendingPermission }
  | { type: 'permission_resolved'; permission_id: string; task_id: string; decision: Decision }
  | { type: 'turn_snapshotted'; task_id: string; turn: TurnRecord }
  | { type: 'diff_changed'; task_id: string }
  | { type: 'inbox_changed' }
  | { type: 'repo_updated'; repo: Repo }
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
