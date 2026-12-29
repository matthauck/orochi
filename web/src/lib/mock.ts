// In-memory fake backend + fake event stream implementing `Api`. Enabled with VITE_MOCK=1 or ?mock=1.

import { cleanTitle } from './rename';
import type { Api, EventHandlers, TaskQuery } from './api';
import { ApiError } from './api';
import { FULL_WHOAMI } from './scope';
import { diffFile } from './mockdiff';
import * as D from './mockdata';
import { createMockRules } from './mockrules';
import { createMockReport } from './mockreport';
import { createMockPrs } from './mockprs';
import { isSnoozed } from './snooze';
import { foregroundCalls } from './subwork';
import { isRewound, rewindsOf } from './rewind';
import { vendorOf, vendorOfHarness } from './capabilities';
import { CODEX_CAPS, MOCK_OPTIONS, mockEffective, validateMockSettings } from './mocksettings';
import { composeMessage, evaluateComment, sortForSend } from './comments';
import type {
  ClaudeAuthStatus,
  CodexAuthStatus,
  BazelPoolStatus,
  BuildsStatus,
  Completions,
  AgentState,
  AttachmentRef,
  Comment,
  CommentAnchor,
  Decision,
  DiffFile,
  DiffResponse,
  InboxItem,
  OrochiEvent,
  PendingPermission,
  Repo,
  SubWork,
  TaskDeleteSummary,
  TaskStatus,
  TaskUsage,
  TaskView,
  TranscriptEntry,
  Turn,
  TurnRecord,
} from './types';

const ago = (s: number) => new Date(Date.now() - s * 1000).toISOString();
const now = () => new Date().toISOString();
/** A placeholder screenshot for seeded attachments (an SVG; the real daemon serves the uploaded bytes). */
function mockImage(label: string): Blob {
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="640" height="360" viewBox="0 0 640 360"><rect width="640" height="360" fill="#1e293b"/><rect x="24" y="24" width="592" height="36" rx="6" fill="#334155"/><text x="40" y="48" fill="#f87171" font-family="monospace" font-size="16">FAILED scheduler_leases_in_order (${label})</text><g fill="#94a3b8" font-family="monospace" font-size="14"><text x="40" y="100">assertion failed: left == right</text><text x="40" y="124">  left: [2, 1]</text><text x="40" y="148">  right: [1, 2]</text></g></svg>`;
  return new Blob([svg], { type: 'image/svg+xml' });
}
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
let idc = 0;
const id = (p: string) => `${p}${(++idc).toString().padStart(4, '0')}`;

const LANG: Record<string, string> = {
  rs: 'rust', ts: 'typescript', js: 'javascript', json: 'json', py: 'python', go: 'go',
  sh: 'shell', md: 'markdown', toml: 'toml', yml: 'yaml', yaml: 'yaml', css: 'css', svelte: 'svelte',
};
const langOf = (p: string) => LANG[p.split('.').pop() ?? ''] ?? null;

type Files = Record<string, string>;
/** Versions: key '0' = base, '1'..'N' = snapshots, 'live' = working tree. */
type Versions = Record<string, Files>;

/** Skill / command names the mock offers after a `/`; `userOnly` drops the project command. */
function mockCompletions(source: 'session' | 'repo' | 'scan', userOnly = false): Completions {
  return {
    source,
    skills: [
      { name: 'code-review', description: 'Review the current diff or a PR for correctness bugs' },
      { name: 'simplify', description: 'Review changed code for reuse, simplification and efficiency, then apply fixes' },
      { name: 'security-review', description: 'Complete a security review of the pending changes on the current branch' },
      { name: 'frontend-design:frontend-design', description: 'Guidance for distinctive, intentional visual design' },
      { name: 'design:ux-copy', description: 'Write or review UX copy: microcopy, error messages, empty states' },
      { name: 'claude-api', description: 'Reference for the Claude API / Anthropic SDK' },
      { name: 'run', description: "Launch and drive this project's app to see a change working" },
      { name: 'no-mistakes' },
    ],
    commands: [
      { name: 'compact', description: 'Summarize the conversation to free up context' },
      { name: 'context' },
      { name: 'init' },
      { name: 'model' },
      ...(userOnly ? [] : [{ name: 'review-pr', description: 'Review a pull request (project command)' }]),
    ],
  };
}

export function createMockApi(): Api {
  const handlers = new Set<EventHandlers>();
  const emit = (e: OrochiEvent) => handlers.forEach((h) => h.onEvent(e));
  const bgOut: Record<string, string> = {};
  const utf8Bytes = (x: string) => new TextEncoder().encode(x).length;
  // The host's Claude login: signed in; "Sign in to Claude on the host" walks the remote flow (`a#b` works, `bad#b` is refused).
  let claudeAuth: ClaudeAuthStatus = {
    logged_in: true, auth_method: 'claude.ai', email: 'you@example.com',
    login_expires_at: new Date(Date.now() + 5 * 86_400_000).toISOString(), checked_at: new Date().toISOString(),
  };
  let claudeLogin: ClaudeAuthStatus['login'] = null;
  const claudeStatus = (): ClaudeAuthStatus => ({ ...claudeAuth, login: claudeLogin ? { ...claudeLogin } : null });

  // The host's Codex login: signed out; signing in succeeds on its own a few seconds later.
  let codexAuth: CodexAuthStatus = { available: true, logged_in: false, checked_at: new Date().toISOString() };
  let codexLogin: CodexAuthStatus['login'] = null;
  const codexStatus = (): CodexAuthStatus => ({ ...codexAuth, login: codexLogin ? { ...codexLogin } : null });

  // The shared Bazel pool: off, so the mock shows no chip (set mode 'local' with a repo to try it).
  let bazelPool: BazelPoolStatus = { mode: 'off', state: 'off', slots: 8, repos: [], install_version: '1.10.0' };

  const agentRules: Record<string, string> = {};
  // Stand-in for the daemon's content hash.
  const mockRevision = (t: string) => `${t.length}-${[...t].reduce((h, c) => (h * 31 + c.charCodeAt(0)) >>> 0, 7).toString(16)}`;
  const repos: Repo[] = [
    mkRepo('R1', 'orochi', 'mhauck/orochi'),
    mkRepo('R2', 'webapp', 'acme/webapp'),
    mkRepo('R3', 'infra', 'acme/infra'),
    mkRepo('R4', 'billing', 'platform/billing', 'ghe.corp.example'),
  ];
  const tasks: Record<string, TaskView> = {};
  const transcripts: Record<string, TranscriptEntry[]> = {};
  const perms: Record<string, PendingPermission> = {};
  const turns: Record<string, TurnRecord[]> = {};
  const versions: Record<string, Versions> = {};
  const comments: Record<string, Comment[]> = {};
  /** Running mock `!` commands. */
  const shellRuns: Record<string, { tid: string; stop: boolean }> = {};

  function mkRepo(rid: string, name: string, full: string, host = 'github.com'): Repo {
    return {
      id: rid, name, full_name: full, root_path: `/Users/me/src/${host}/${full}`,
      bare_path: `/Users/me/src/${host}/${full}/.bare`, remote_url: `git@${host}:${full}.git`,
      default_branch: 'main', forge_id: null, pool_size: 3, created_at: ago(86400 * 9),
    };
  }

  /** Realistic usage: a context fill (tokens of a window) and what the task cost so far. */
  function mkUsage(ctx: number | null, window: number | null, cost: number): TaskUsage {
    const spent = cost > 0;
    return {
      context_tokens: ctx, context_window: window, context_window_assumed: false,
      context_pct: ctx != null && window ? Math.round((ctx / window) * 1000) / 10 : null,
      cost_usd: cost, input_tokens: spent ? Math.round(cost * 9000) : 0, output_tokens: spent ? Math.round(cost * 24000) : 0,
      cache_read_tokens: spent ? Math.round(cost * 600000) : 0, cache_write_tokens: spent ? Math.round(cost * 70000) : 0,
    };
  }

  /** A rough stand-in for the daemon's `TaskStatus::derive` (no git, no PR mirror): a `done`
   * verdict keeps whatever ship/PR status the task was seeded with. */
  function mockStatus(t: TaskView): TaskStatus {
    if (t.archived_at) return 'archived';
    if (t.done_at) return 'done';
    if (t.starting && !t.agent_state) return 'starting';
    if (t.pending_permissions > 0 || t.agent_state === 'waiting_permission') return 'needs_approval';
    if (t.agent_state === 'running') return t.waiting_on === 'ci' ? 'waiting_on_ci' : 'running';
    if (t.agent_status === 'needs_input' || t.agent_state === 'waiting_input') return 'needs_input';
    if (t.agent_status === 'blocked') return 'blocked';
    if (t.agent_state === 'errored') return 'errored';
    if (t.status === 'merged') return 'merged';
    if (t.agent_status === 'waiting') return 'waiting';
    if (t.agent_status === 'done') {
      if (t.kind === 'review') return t.pr_number ? (t.status === 'waiting_on_author' ? t.status : 'your_verdict') : 'review_submitted';
      const shipped: TaskStatus[] = ['unpushed', 'no_pr', 'in_review', 'conflicts', 'ci_failed', 'changes_requested', 'approved'];
      return shipped.includes(t.status) ? t.status : 'ready';
    }
    return t.agent_state === 'stopped' ? 'stopped' : t.agent_state ? 'idle' : 'new';
  }

  function mkTask(
    tid: string, title: string, repo: string, branch: string, turn: Turn, state: AgentState | null,
    age: number, extra: Partial<TaskView> = {},
  ): TaskView {
    const r = repos.find((x) => x.id === repo)!;
    const t: TaskView = {
      id: tid, title, repo_id: repo, slot_id: `S-${tid}`, branch, kind: 'work', base_commit: 'a1b2c3d',
      pr_number: null, created_at: ago(age + 3600), updated_at: ago(age), done_at: null, seen_turn: 0,
      turn, agent_state: state, pending_permissions: 0, turn_count: 0, repo_name: r.name, slot_name: '00',
      waiting_since: turn === 'me' ? ago(age) : null, archived_at: null, snoozed_until: null, snooze_until_activity: false,
      usage: mkUsage(null, null, 0), status: 'new', ...extra,
    };
    t.status = mockStatus(t);
    t.effective = mockEffective(t);
    tasks[tid] = t;
    transcripts[tid] = [];
    turns[tid] = [];
    return t;
  }

  function put(tid: string, e: Record<string, unknown>, ts = now()): TranscriptEntry {
    const list = transcripts[tid];
    const entry = { seq: list.length + 1, task_id: tid, session_id: `SES-${tid}`, ts, ...e } as TranscriptEntry;
    list.push(entry);
    return entry;
  }
  const push = (tid: string, e: Record<string, unknown>) => {
    const entry = put(tid, e);
    emit({ type: 'transcript_appended', entry });
    return entry;
  };

  function setTask(tid: string, patch: Partial<TaskView>) {
    const t = tasks[tid];
    Object.assign(t, patch, { updated_at: now() });
    t.status = mockStatus(t);
    if (('agent_state' in patch || 'turn' in patch) && t.snooze_until_activity) Object.assign(t, { snoozed_until: null, snooze_until_activity: false });
    t.waiting_since = t.turn === 'me' ? (patch.waiting_since ?? t.waiting_since ?? now()) : null;
    emit({ type: 'task_updated', task: { ...t } });
    emit({ type: 'inbox_changed' });
  }

  /** Stream an assistant message in growing partial chunks (same seq/message_id). */
  async function stream(tid: string, text: string, alive: () => boolean = () => true) {
    const mid = id('msg_');
    const entry = put(tid, { type: 'assistant_text', message_id: mid, text: '', partial: true });
    for (let i = 0; i < text.length && alive(); ) {
      i = Math.min(text.length, i + 6 + Math.floor(Math.random() * 10));
      const e = entry as Extract<TranscriptEntry, { type: 'assistant_text' }>;
      e.text = text.slice(0, i);
      e.partial = i < text.length;
      emit({ type: 'transcript_appended', entry: { ...e } });
      await sleep(60);
    }
  }

  /** Stream an extended-thinking block (same seq, growing text), then close it with a duration. */
  async function think(tid: string, text: string, ms = 2500, alive: () => boolean = () => true) {
    const t0 = Date.now();
    const entry = put(tid, { type: 'thinking', text: '', partial: true }) as Extract<TranscriptEntry, { type: 'thinking' }>;
    emit({ type: 'transcript_appended', entry: { ...entry } });
    const steps = 8;
    for (let k = 1; k <= steps && alive(); k++) {
      await sleep(ms / steps);
      entry.text = text.slice(0, Math.ceil((text.length * k) / steps));
      emit({ type: 'transcript_appended', entry: { ...entry } });
    }
    entry.partial = false;
    entry.duration_ms = Date.now() - t0;
    emit({ type: 'transcript_appended', entry: { ...entry } });
  }

  /**
   * Demo behaviour: when a turn finishes, the "agent" acts on comments that were sent for it. Cycles through
   * (a) edit the quoted line, (b) insert a line above it (shifts line numbers; quote intact), (c) delete the
   * quoted lines (quote gone), (d) leave untouched.
   */
  function simulateEdits(tid: string, n: number) {
    const live = versions[tid]?.live;
    if (!live) return;
    const onItems = (comments[tid] ?? []).filter((c) => c.report_item && c.status === 'sent' && c.sent_in_turn === n && c.author === 'user');
    for (const c of onItems) agentReportReply(tid, c);
    const sent = (comments[tid] ?? []).filter((c) => !c.report_item && c.status === 'sent' && c.sent_in_turn === n && c.anchor.side === 'new' && c.author === 'user');
    sent.forEach((c, i) => {
      agentReply(tid, c, i % 4);
      const f = live[c.anchor.path];
      if (f === undefined) return;
      const lines = f.split('\n');
      const at = lines.findIndex((l, k) => l.trimEnd() === c.quote[0].trimEnd() && k + 1 >= c.anchor.start_line - 2);
      if (at < 0) return;
      const mode = i % 4;
      if (mode === 0) lines[at] = `${lines[at]} // addressed review comment`;
      else if (mode === 1) lines.splice(at, 0, '// (agent) added a note above this block');
      else if (mode === 2) lines.splice(at, c.quote.length);
      live[c.anchor.path] = lines.join('\n');
    });
  }

  /** Demo behaviour: the agent answers a sent comment through the `comment_reply` MCP tool (and resolves it when addressed). */
  function agentReply(tid: string, c: Comment, mode: number) {
    if (mode === 3) return; // left unanswered
    const resolve = mode === 0;
    const body = [
      'Done: addressed in this turn.',
      'I kept the existing behaviour here and added a note above the block instead.',
      'I removed these lines, since nothing else used them.',
    ][mode];
    const reply: Comment = {
      ...c, quote: [...c.quote], id: id('C'), body, status: 'sent', reply_to: c.id, author: 'agent',
      created_at: now(), sent_at: now(), lines_changed_since_sent: false, reactions: [],
    };
    const tu = id('toolu_');
    push(tid, { type: 'tool_use', tool_use_id: tu, name: 'mcp__orochi__comment_reply', input: { comment_id: c.id, body, resolve } });
    push(tid, { type: 'tool_result', tool_use_id: tu, ok: true, summary: JSON.stringify({ comment_id: reply.id, resolved: resolve }) });
    (comments[tid] ??= []).push(reply);
    emit({ type: 'comment_created', comment: { ...reply } });
    if (resolve) {
      c.status = 'resolved';
      emit({ type: 'comment_updated', comment: { ...c } });
    }
  }

  /** Demo behaviour: the agent answers a comment on a report item in its thread. */
  function agentReportReply(tid: string, c: Comment) {
    const body = 'Good question :thinking: I picked it for the reason in the detail; say the word and I will change it.';
    const reply: Comment = { ...c, quote: [...c.quote], id: id('C'), body, status: 'sent', reply_to: c.id, author: 'agent', created_at: now(), sent_at: now(), reactions: [] };
    const tu = id('toolu_');
    push(tid, { type: 'tool_use', tool_use_id: tu, name: 'mcp__orochi__comment_reply', input: { comment_id: c.id, body, resolve: false } });
    push(tid, { type: 'tool_result', tool_use_id: tu, ok: true, summary: JSON.stringify({ comment_id: reply.id, resolved: false }) });
    (comments[tid] ??= []).push(reply);
    emit({ type: 'comment_created', comment: { ...reply } });
  }

  function reevaluate(tid: string, n: number) {
    const files = versions[tid]?.[String(n)] ?? versions[tid]?.live ?? {};
    for (const c of comments[tid] ?? []) {
      if (c.report_item) continue;
      const next = evaluateComment(c, files[c.anchor.path], n);
      const changed = (Object.keys(next) as Array<keyof typeof next>).some((k) => next[k] !== c[k]);
      if (changed) {
        Object.assign(c, next);
        emit({ type: 'comment_updated', comment: { ...c } });
      }
    }
  }

  /** Diff of two file maps (mock git). */
  function diffOf(a: Files, b: Files, only?: string[]): DiffFile[] {
    const want = only?.length ? new Set(only) : null;
    const paths = [...new Set([...Object.keys(a), ...Object.keys(b)])].filter((p) => !want || want.has(p)).sort();
    return paths.map((p) => diffFile(p, a[p], b[p], langOf(p))).filter((f): f is DiffFile => !!f);
  }
  const statsOf = (files: DiffFile[]) => ({ files: files.length, additions: files.reduce((s, f) => s + f.additions, 0), deletions: files.reduce((s, f) => s + f.deletions, 0) });
  /** The message that started the latest turn: first line of the last delivered user message. */
  function lastPrompt(tid: string): string | null {
    const u = [...(transcripts[tid] ?? [])].reverse().find((e) => e.type === 'user_message' && !e.queued && !e.withdrawn);
    return u && u.type === 'user_message' ? (u.text.split('\n')[0].trim().slice(0, 200) || null) : null;
  }
  // Mock git history: every turn but the latest was committed (commit k = snapshot k); the rest is uncommitted.
  const BASE_SHA = 'ba5e000000000000000000000000000000000000';
  const commitSha = (tid: string, k: number) => `c${k}${tid.toLowerCase().replace(/[^0-9a-f]/g, '')}`.padEnd(40, 'e').slice(0, 40);
  const headTurn = (tid: string) => Math.max(0, (tasks[tid]?.turn_count ?? 0) - 1);
  const COMMIT_SUBJECTS = ['Extract the config loader module', 'Return Result from load and update main', 'Add loader tests', 'Polish', 'More polish'];

  async function finishTurn(tid: string, state: AgentState = 'idle') {
    const t = tasks[tid];
    const n = t.turn_count + 1;
    if (versions[tid]) simulateEdits(tid, n);
    const rec: TurnRecord = {
      n, task_id: tid, session_id: `SES-${tid}`, snapshot_ref: `${n}`.padStart(7, 'f'), summary: null,
      files_touched: Object.keys(versions[tid]?.live ?? {}).slice(0, 2),
      usage: { input_tokens: 1200, output_tokens: 340, cache_read_tokens: 9000, cache_creation_tokens: 0, cost_usd: 0.04 },
      created_at: now(),
      prompt: lastPrompt(tid),
      stats: versions[tid] ? statsOf(diffOf(resolveVersion(tid, `turn:${n - 1}`), versions[tid].live)) : null,
    };
    turns[tid].push(rec);
    if (versions[tid]) versions[tid][String(n)] = { ...versions[tid].live };
    emit({ type: 'turn_snapshotted', task_id: tid, turn: rec });
    if (versions[tid]) reevaluate(tid, n);
    const u = t.usage ?? mkUsage(null, null, 0);
    const ctx = (u.context_tokens ?? 18_000) + 6_500;
    setTask(tid, { agent_state: state, turn: 'me', turn_count: n, usage: mkUsage(ctx, u.context_window ?? 200_000, u.cost_usd + 0.04) });
    emit({ type: 'session_state_changed', task_id: tid, session_id: `SES-${tid}`, state, turn: 'me' });
    emit({ type: 'notification', kind: 'turn_finished', title: `Turn finished: ${t.title}`, body: 'The agent finished and is waiting for you.', route: `#/task/${tid}`, priority: 3 });
  }

  // Messages sent while a turn runs are held here (like the daemon does) and delivered when it ends.
  const held: Record<string, number[]> = {};
  /** Uploaded images (in memory; a real daemon keeps them on disk). */
  const attachmentBlobs: Record<string, Blob> = {};
  const gens: Record<string, number> = {};

  /** Hand held messages back (interrupt / withdraw): flag the entries, tell clients, return the texts. */
  function withdrawHeld(tid: string, seqs: number[], reason: 'interrupt' | 'withdraw') {
    const restored: Array<{ seq: number; text: string; attachments?: AttachmentRef[] }> = [];
    for (const seq of seqs) {
      const e = transcripts[tid].find((x) => x.seq === seq);
      if (!e || e.type !== 'user_message') continue;
      e.queued = false;
      e.withdrawn = true;
      emit({ type: 'transcript_appended', entry: { ...e } });
      restored.push({ seq, text: e.text, ...(e.attachments?.length ? { attachments: e.attachments } : {}) });
    }
    if (restored.length) emit({ type: 'messages_withdrawn', task_id: tid, restored, reason });
    return restored;
  }

  function deliverHeld(tid: string) {
    const seqs = held[tid] ?? [];
    held[tid] = [];
    if (!seqs.length) return;
    const texts: string[] = [];
    for (const seq of seqs) {
      const e = transcripts[tid].find((x) => x.seq === seq);
      if (!e || e.type !== 'user_message') continue;
      e.queued = false;
      emit({ type: 'transcript_appended', entry: { ...e } });
      texts.push(e.text);
    }
    void reply(tid, texts.join('\n\n'));
  }

  /** Background clone: progress events for ~5s, then ready (or failed for URLs containing "fail"). */
  const clones: Record<string, Promise<boolean>> = {};
  async function simulateClone(r: Repo, fail: boolean): Promise<boolean> {
    const steps: Array<[NonNullable<NonNullable<Repo['clone']>['phase']>, string, number]> = [
      ['clone', 'Receiving objects', 20], ['clone', 'Receiving objects', 55], ['clone', 'Receiving objects', 90], ['clone', 'Resolving deltas', 60],
      ['fetch', 'Receiving objects', 100], ['worktrees', 'worktree 00', 33], ['worktrees', 'worktree 01', 67], ['worktrees', 'worktree 02', 100],
    ];
    for (const [phase, message, percent] of steps) {
      await sleep(600);
      if (fail && phase === 'fetch') {
        r.clone = { ...r.clone!, state: 'failed', error: 'fatal: Could not read from remote repository.' };
        emit({ type: 'repo_updated', repo: { ...r } });
        return false;
      }
      r.clone = { ...r.clone!, phase, message, percent };
      emit({ type: 'repo_clone_progress', repo_id: r.id, clone: { ...r.clone } });
    }
    delete r.clone;
    emit({ type: 'repo_updated', repo: { ...r } });
    return true;
  }

  /** A task that needs a worktree: `starting` is `worktree` for ~1.5s, then `agent` for ~0.5s, then it runs. */
  async function startSim(tid: string, prompt: string) {
    setTask(tid, { starting: 'worktree', slot_id: null, slot_name: null, agent_state: null, turn: 'agent' });
    push(tid, { type: 'system', level: 'info', text: 'getting a worktree…' });
    await sleep(1500);
    setTask(tid, { starting: 'agent', slot_id: `S-${tid}`, slot_name: '00' });
    await sleep(500);
    delete tasks[tid].starting;
    await reply(tid, prompt);
  }

  async function reply(tid: string, userText: string) {
    const gen = (gens[tid] = (gens[tid] ?? 0) + 1);
    const alive = () => gens[tid] === gen;
    setTask(tid, { agent_state: 'running', turn: 'agent' });
    await sleep(500);
    if (!alive()) return;
    await think(tid, 'The user wants a quick look at the code. Start with a grep, then summarise what is there.', 1800, alive);
    if (!alive()) return;
    await stream(tid, `Understood: "${userText.slice(0, 60)}". Let me take a look at the relevant code.`, alive);
    if (!alive()) return;
    const tu = id('toolu_');
    push(tid, { type: 'tool_use', tool_use_id: tu, name: 'Grep', input: { pattern: userText.split(' ')[0] || 'todo', path: 'src' } });
    await sleep(4500); // long enough to try queueing a message and interrupting
    if (!alive()) return;
    push(tid, { type: 'tool_result', tool_use_id: tu, ok: true, summary: 'src/config.rs:12\nsrc/main.rs:4' });
    const reason = 'change made, build green';
    await stream(tid, 'Found two relevant places. I made the change and the build is green. (This reply is simulated by the mock backend.)', alive);
    if (!alive()) return;
    // The daemon takes the status from the reply's last line and adds it as an entry.
    push(tid, { type: 'agent_status', status: 'done', reason });
    await finishTurn(tid);
    setTask(tid, { agent_status: 'done', agent_status_reason: reason });
    deliverHeld(tid);
  }

  // ---------------- seed data ----------------

  // A: running + live streaming script
  mkTask('T1', 'Fix flaky scheduler test', 'R1', 'mhauck/fix-flaky-scheduler', 'agent', 'running', 95, { usage: mkUsage(61_300, 200_000, 0.18) });
  put('T1', { type: 'user_message', text: 'The scheduler_leases_in_order test is flaky on CI. Find the race and fix it without sleeping.', queued: false }, ago(300));
  put('T1', { type: 'user_message', text: 'Here is the CI failure for reference.', queued: false, attachments: [{ id: 'MOCKATT1', media_type: 'image/png', size: 640 }, { id: 'MOCKFILE1', media_type: 'application/pdf', size: 184_320, name: 'ci-run-4521.pdf' }] }, ago(290));
  put('T1', { type: 'assistant_text', message_id: 'm1', text: "I'll start by reading the test and the pool implementation.", partial: false }, ago(290));
  put('T1', { type: 'tool_use', tool_use_id: 'tu1', name: 'Read', input: { file_path: 'crates/orochi-daemon/src/scheduler.rs' } }, ago(285));
  put('T1', { type: 'tool_result', tool_use_id: 'tu1', ok: true, summary: '212 lines (pool, lease, release, wait_idle)' }, ago(284));
  put('T1', { type: 'tool_use', tool_use_id: 'td1', name: 'TodoWrite', input: { todos: [
    { content: 'Read the scheduler and its test', status: 'completed', activeForm: 'Reading the scheduler and its test' },
    { content: 'Find the race in lease release', status: 'completed', activeForm: 'Finding the race in lease release' },
    { content: 'Add wait_idle() to the pool', status: 'in_progress', activeForm: 'Adding wait_idle() to the pool' },
    { content: 'Replace the sleep in the test', status: 'pending', activeForm: 'Replacing the sleep in the test' },
    { content: 'Run the scheduler tests 50x', status: 'pending', activeForm: 'Running the scheduler tests 50x' },
  ] } }, ago(283));
  put('T1', { type: 'tool_result', tool_use_id: 'td1', ok: true, summary: 'Todos have been modified successfully.' }, ago(283));
  versions['T1'] = { '0': { 'crates/orochi-daemon/tests/scheduler.rs': D.SCHED_BASE }, live: { 'crates/orochi-daemon/tests/scheduler.rs': D.SCHED_BASE } };

  // B: waiting on permission
  mkTask('T2', 'Add retry with backoff to HTTP client', 'R2', 'mhauck/http-retry', 'me', 'waiting_permission', 240, { pending_permissions: 1, usage: mkUsage(171_800, 200_000, 1.37) });
  put('T2', { type: 'user_message', text: 'Add exponential backoff with jitter to src/http/client.ts. Retry on 429 and 5xx, max 4 attempts.', queued: false }, ago(900));
  put('T2', { type: 'user_message', text: "orochi is about to restart, which will kill this session's subagents and background jobs. Do not start new subagents or background jobs. Let the ones already running finish, then wrap up at a good stopping point and end your turn; you will be told to continue after the restart.", queued: false, steered: true, notice: 'restart_pending' }, ago(700));
  put('T2', { type: 'system', level: 'info', text: 'daemon restarted while a turn was in progress; resuming the turn' }, ago(650));
  put('T2', { type: 'user_message', text: 'The orochi daemon restarted while you were working, which interrupted your turn. Continue where you left off; check the state of anything you were in the middle of (a command, a push) before redoing it.', queued: false, notice: 'restarted' }, ago(650));
  // Another task's agent wrote to this one (`message_task`); T3 shows the sending side.
  put('T2', { type: 'user_message', text: '[from task "Refactor config loader" (T3), another orochi task. Reply with message_task and task_id `T3` if it asks you something.]\n\n`load()` now returns `Result<Config, ConfigError>`. Your client reads `retry.max_attempts` from it: handle the error instead of unwrapping.\n\nWhat changed:\n- a missing file is `ConfigError::NotFound`\n- bad TOML is `ConfigError::Parse` with the line\n- `retry.max_attempts` defaults to 3 when absent\n\nI have not touched `src/http/`; that part is yours.', queued: false, steered: true, from_task: { task_id: 'T3', title: 'Refactor config loader' } }, ago(320));
  put('T2', { type: 'assistant_text', message_id: 'm2', text: 'I added `retryWithBackoff` and wired it into `request()`. Now I want to run the unit tests to confirm the timing behavior.\n\n- jitter is full-jitter, capped at 8s\n- `Retry-After` is respected when present', partial: false }, ago(300));
  const p: PendingPermission = { id: 'P1', task_id: 'T2', session_id: 'SES-T2', tool: 'Bash', input: { command: 'npm test -- --run src/http/client.test.ts', description: 'Run HTTP client tests' }, requested_at: ago(240) };
  perms.P1 = p;
  put('T2', { type: 'permission_prompt', permission_id: 'P1', tool: 'Bash', input: p.input, decision: null }, ago(240));
  versions['T2'] = { '0': {}, live: {} };

  // C: idle, finished 3 turns, multi-file diff
  mkTask('T3', 'Refactor config loader', 'R1', 'mhauck/config-loader', 'me', 'idle', 1500, { turn_count: 3, seen_turn: 1, usage: mkUsage(84_100, 200_000, 0.42) });
  put('T3', { type: 'user_message', text: "Split config loading out of config.rs into its own module and stop silently swallowing parse errors.", queued: false }, ago(3000));
  put('T3', { type: 'assistant_text', message_id: 'm3a', text: "Plan: (1) extract `loader.rs`, (2) make `load` return `Result`, (3) update `main.rs`, (4) add tests.", partial: false }, ago(2990));
  {
    const plan = '# Split config loading\n\n1. Extract `loader.rs` from `config.rs`\n2. Make `load` return `Result<Config, ConfigError>`\n3. Update `main.rs` to report parse errors\n4. Add tests for a missing file and bad TOML';
    put('T3', { type: 'tool_use', tool_use_id: 'tplan', name: 'ExitPlanMode', input: { plan } }, ago(2985));
    put('T3', { type: 'permission_prompt', permission_id: 'PPLAN', tool: 'ExitPlanMode', input: { plan }, decision: 'allow' }, ago(2984));
    put('T3', { type: 'tool_result', tool_use_id: 'tplan', ok: true, summary: 'User has approved your plan.' }, ago(2950));
    put('T3', { type: 'tool_use', tool_use_id: 'tmsg', name: 'mcp__orochi__message_task', input: { task_id: 'T2', message: '`load()` now returns `Result<Config, ConfigError>`. Your client reads `retry.max_attempts` from it: handle the error instead of unwrapping.' } }, ago(2940));
    put('T3', { type: 'tool_result', tool_use_id: 'tmsg', ok: true, summary: 'Delivered to task "Add retry with backoff to HTTP client" (task T2). Its answer, if any, arrives as a message from it.' }, ago(2939));
  }
  put('T3', { type: 'tool_use', tool_use_id: 'tc1', name: 'Edit', input: { file_path: 'src/config/loader.rs', old_string: '', new_string: 'pub fn load(...)' } }, ago(2900));
  put('T3', { type: 'tool_result', tool_use_id: 'tc1', ok: true, summary: 'Created src/config/loader.rs' }, ago(2899));
  put('T3', { type: 'tool_use', tool_use_id: 'tc2', name: 'Bash', input: { command: 'cargo test -p orochi-cli' } }, ago(1700));
  put('T3', { type: 'tool_result', tool_use_id: 'tc2', ok: false, summary: 'error[E0599]: no method named `unwrap_or_default` found for enum `Result<Config, LoadError>`\n  --> src/config/loader.rs:14:41' }, ago(1690));
  put('T3', { type: 'assistant_text', message_id: 'm3b', text: 'Fixed the compile error and added two tests for the missing-file and malformed-TOML cases. Everything passes.\n\n```rust\nlet c = load(&path)?;\n```\n\nI also noted the behavior change in the README.', partial: false }, ago(1520));
  put('T3', { type: 'system', level: 'info', text: 'Turn 3 finished (cost $0.12)' }, ago(1500));
  {
    const out = 'running 2 tests\ntest loader::missing_file ... ok\ntest loader::bad_toml ... FAILED\n\nfailures:\n    loader::bad_toml\n\ntest result: FAILED. 1 passed; 1 failed\n';
    put('T3', {
      type: 'shell_run', session_id: null, run_id: 'SH-T3-1', command: 'cargo test -p orochi-cli loader', cwd: '/Users/me/src/github.com/mhauck/orochi/wt/00',
      status: 'exited', started_at: ago(1400), finished_at: ago(1392), exit_code: 101, signal: null, output: out, output_bytes: out.length, omitted_bytes: 0,
    }, ago(1400));
  }
  versions['T3'] = {
    '0': { 'src/config.rs': D.CONFIG_V0, 'src/main.rs': D.MAIN_V0, 'Cargo.toml': D.CARGO_V0 },
    '1': { 'src/config.rs': D.CONFIG_V1, 'src/config/loader.rs': D.LOADER_V1, 'src/main.rs': D.MAIN_V0, 'Cargo.toml': D.CARGO_V0 },
    '2': { 'src/config.rs': D.CONFIG_V2, 'src/config/loader.rs': D.LOADER_V2, 'src/main.rs': D.MAIN_V2, 'Cargo.toml': D.CARGO_V2 },
    '3': { 'src/config.rs': D.CONFIG_V2, 'src/config/loader.rs': D.LOADER_V3, 'src/main.rs': D.MAIN_V2, 'Cargo.toml': D.CARGO_V2, 'README.md': D.README_V3 },
    live: { 'src/config.rs': D.CONFIG_V2, 'src/config/loader.rs': D.LOADER_V3, 'src/main.rs': D.MAIN_V2, 'Cargo.toml': D.CARGO_V2, 'README.md': D.README_V3 },
  };
  turns['T3'] = [1, 2, 3].map((n) => ({
    n, task_id: 'T3', session_id: 'SES-T3', snapshot_ref: `${n}`.repeat(7), created_at: ago(3000 - n * 600),
    summary: ['Extract loader module', 'Return Result, update main', 'Tests and README'][n - 1],
    files_touched: Object.keys(versions['T3'][String(n)]),
    usage: { input_tokens: 4000, output_tokens: 900, cache_read_tokens: 30000, cache_creation_tokens: 0, cost_usd: 0.04 },
    prompt: ['Split the config loader out of config.rs into its own module.', 'Make load() return a Result and handle it in main.', 'Add tests for the loader and document the format in the README.'][n - 1],
    stats: statsOf(diffOf(versions['T3'][String(n - 1)], versions['T3'][String(n)])),
  }));
  // A sent review comment on T3 and the agent's `comment_reply` answer (shows chips + agent replies in the mock).
  {
    const loader = D.LOADER_V3.split('\n');
    const [s0, e0] = [14, 15];
    const seed: Comment = {
      id: 'CSEED1', task_id: 'T3', anchor: { snapshot: '3333333', turn: 3, path: 'src/config/loader.rs', start_line: s0, end_line: e0, side: 'new' },
      quote: loader.slice(s0 - 1, e0), body: 'Return a typed error here instead of unwrap.', status: 'sent', reply_to: null, author: 'user',
      created_at: ago(1400), sent_at: ago(1400), sent_in_turn: 3, outdated: false, lines_changed_since_sent: false,
      current_start_line: s0, current_end_line: e0,
    };
    const agentSeed: Comment = {
      ...seed, quote: [...seed.quote], id: 'CSEED2', body: 'Changed `load` to return `Result<Config, LoadError>`; `main.rs` now propagates it with `?`.',
      reply_to: 'CSEED1', author: 'agent', created_at: ago(1380), sent_at: ago(1380),
    };
    comments['T3'] = [seed, agentSeed];
    put('T3', { type: 'user_message', text: composeMessage([seed], undefined, null), queued: false }, ago(1400));
    put('T3', { type: 'tool_use', tool_use_id: 'tcr1', name: 'mcp__orochi__comment_reply', input: { comment_id: 'CSEED1', body: agentSeed.body, resolve: false } }, ago(1380));
    put('T3', { type: 'tool_result', tool_use_id: 'tcr1', ok: true, summary: '{"comment_id":"CSEED2","resolved":false}' }, ago(1379));
  }

  // D: errored
  mkTask('T8', 'Fix proration rounding', 'R4', 'mhauck/proration', 'agent', 'running', 600);
  mkTask('T4', 'Investigate slow CI cache restore', 'R3', 'mhauck/ci-cache', 'me', 'errored', 3700, { usage: mkUsage(196_500, 200_000, 3.05) });
  put('T4', { type: 'user_message', text: 'Why is the cache restore step taking 4 minutes? Look at .github/workflows/ci.yml', queued: false }, ago(4000));
  put('T4', { type: 'system', level: 'error', text: 'claude process exited with status 1: API error (overloaded)' }, ago(3700));
  versions['T4'] = { '0': {}, live: {} };

  // E: waiting on others (PR open)
  mkTask('T5', 'Docs: API examples for tasks endpoint', 'R2', 'mhauck/docs-api', 'others', 'idle', 7200, { pr_number: 482, turn_count: 1, seen_turn: 1, usage: mkUsage(23_400, 1_000_000, 0.07) });
  // Review session on a review-requested PR (acme/webapp#497): its inbox row opens this task's PR tab.
  mkTask('T20', 'Review: Refactor session store', 'R2', 'me/review-pr-497', 'others', 'idle', 5400, { kind: 'review', pr_number: 497, turn_count: 1, seen_turn: 1 });
  put('T20', { type: 'user_message', text: 'Review acme/webapp#497 (read-only) and summarise the risks.', queued: false }, ago(5600));
  put('T20', { type: 'tool_use', tool_use_id: 'tep20', name: 'EnterPlanMode', input: {} }, ago(5590));
  put('T20', { type: 'tool_result', tool_use_id: 'tep20', ok: true, summary: 'Entered plan mode.' }, ago(5589));
  put('T20', { type: 'assistant_text', message_id: 'm20', text: 'Two risks: the session TTL moves to the store, and the migration is not reversible. Details in the PR tab.', partial: false }, ago(5400));
  versions['T20'] = { '0': {}, live: {} };
  put('T5', { type: 'user_message', text: 'Add curl examples to docs/api.md for POST /api/tasks', queued: false }, ago(9000));
  put('T5', { type: 'assistant_text', message_id: 'm5', text: 'Added examples and opened PR #482. Waiting on review.', partial: false }, ago(7300));
  versions['T5'] = { '0': {}, '1': {}, live: {} };

  // F, G: done tasks (one archived) so archive / unarchive / delete can be tried in mock mode
  mkTask('T6', 'Bump tokio and fix deprecations', 'R1', 'mhauck/bump-tokio', 'nobody', 'stopped', 86400, { done_at: ago(80000), archived_at: ago(80000), slot_id: null, slot_name: null, turn_count: 2, seen_turn: 2, usage: mkUsage(120_000, 200_000, 0.9) });
  put('T6', { type: 'user_message', text: 'Bump tokio to the latest 1.x and fix any deprecation warnings.', queued: false }, ago(90000));
  put('T6', { type: 'assistant_text', message_id: 'm6', text: 'Bumped tokio and replaced the deprecated calls. Committed locally, not pushed yet.', partial: false }, ago(86500));
  versions['T6'] = { '0': {}, '1': {}, '2': {}, live: {} };
  mkTask('T7', 'Typo fixes in README', 'R2', 'mhauck/readme-typos', 'nobody', 'stopped', 259200, { done_at: ago(250000), archived_at: ago(100000), slot_id: null, slot_name: null, turn_count: 1, seen_turn: 1 });
  put('T7', { type: 'user_message', text: 'Fix the typos in README.md.', queued: false }, ago(260000));
  put('T7', { type: 'assistant_text', message_id: 'm7', text: 'Fixed three typos. Pushed and merged.', partial: false }, ago(259000));
  versions['T7'] = { '0': {}, '1': {}, live: {} };

  // A Codex task: its backend has fewer capabilities, so the UI hides plan mode, rewind, fork, etc.
  mkTask('T10', 'Port the retry helper to Codex', 'R1', 'mhauck/retry-helper', 'me', 'idle', 600, {
    model: 'gpt-5-codex', harness: 'codex', capabilities: CODEX_CAPS, turn_count: 1, seen_turn: 0, agent_status: 'done',
    usage: mkUsage(18_000, 400_000, 0.04),
    // A Codex subagent (`subAgentActivity`); it outlives the parent's turn, so it is `backgrounded`.
    activity: { subagents: [{ id: 'call_cxsub1', label: 'count_retry_callers', detail: 'gpt-5-codex', backgrounded: true, status: 'done', started_at: ago(570), ended_at: ago(545), tool_uses: 1, current_tool: null }], background: [] },
  });
  put('T10', { type: 'user_message', text: 'Port the retry helper to use exponential backoff.', queued: false }, ago(580));
  put('T10', { type: 'tool_use', tool_use_id: 'cx_plan1', name: 'mcp__orochi__todo_write', input: { todos: [{ content: 'Read the retry helper', status: 'completed' }, { content: 'Add exponential backoff', status: 'in_progress' }, { content: 'Run the tests', status: 'pending' }] } }, ago(575));
  put('T10', { type: 'tool_result', tool_use_id: 'cx_plan1', ok: true, summary: 'plan updated' }, ago(575));
  put('T10', { type: 'tool_use', tool_use_id: 'call_cxsub1', name: 'Agent', input: { description: 'count_retry_callers', subagent_type: 'gpt-5-codex', agent_path: '/root/count_retry_callers', agent_id: '01a26b9f-c0b2-7801-afb0-1c281b34aed3' } }, ago(570));
  put('T10', { type: 'tool_use', tool_use_id: 'cx_sub_cmd', name: 'Bash', input: { command: 'rg -n "retry\\(" src', cwd: '/repo' }, parent_tool_use_id: 'call_cxsub1' }, ago(565));
  put('T10', { type: 'tool_result', tool_use_id: 'cx_sub_cmd', ok: true, summary: 'src/api.ts:41: retry(fetchUser)', parent_tool_use_id: 'call_cxsub1' }, ago(560));
  put('T10', { type: 'subagent_text', parent_tool_use_id: 'call_cxsub1', text: '`retry()` has one caller: `src/api.ts`.' }, ago(550));
  put('T10', { type: 'tool_result', tool_use_id: 'call_cxsub1', ok: true, summary: '`retry()` has one caller: `src/api.ts`.' }, ago(545));
  put('T10', { type: 'tool_use', tool_use_id: 'cx_edit1', name: 'Edit', input: { file_path: '/repo/src/retry.ts', changes: [
    { path: '/repo/src/retry.ts', kind: { type: 'update', move_path: null }, diff: '@@ -3,5 +3,8 @@ export async function retry<T>(fn: () => Promise<T>) {\n   for (let i = 0; i < 3; i++) {\n     try { return await fn(); } catch (e) {\n-      await sleep(100);\n+      const base = 100 * 2 ** i;\n+      await sleep(base + Math.random() * base);\n     }\n   }\n' },
    { path: '/repo/src/retry.test.ts', kind: { type: 'add' }, diff: "import { retry } from './retry';\ntest('retries', async () => {\n  let n = 0;\n  await retry(async () => { if (n++ < 2) throw new Error('x'); });\n});\n" },
  ] } }, ago(560));
  put('T10', { type: 'tool_result', tool_use_id: 'cx_edit1', ok: true, summary: 'applied 2 file change(s)' }, ago(555));
  put('T10', { type: 'tool_use', tool_use_id: 'cx_cmd1', name: 'Bash', input: { command: 'npm test -- retry', cwd: '/repo' } }, ago(540));
  put('T10', { type: 'tool_result', tool_use_id: 'cx_cmd1', ok: true, summary: 'PASS src/retry.test.ts\n  ✓ retries (12 ms)\n\nTests: 1 passed, 1 total' }, ago(535));
  put('T10', { type: 'assistant_text', message_id: 'm10', text: 'Done: `retry()` now backs off exponentially with jitter. Tests pass.', partial: false }, ago(300));
  versions['T10'] = { '0': {}, '1': {}, live: {} };

  // F: running subagents and a background task (sub-work indicator demo)
  const sw = (id: string, label: string, detail: string | null, backgrounded: boolean, status: SubWork['status'], startedAgo: number, endedAgo: number | null, tool_uses = 0, current_tool: string | null = null): SubWork =>
    ({ id, label, detail, backgrounded, status, started_at: ago(startedAgo), ended_at: endedAgo === null ? null : ago(endedAgo), tool_uses, current_tool });
  mkTask('T9', 'Review module boundaries with subagents', 'R1', 'mhauck/module-boundaries', 'agent', 'running', 120, {
    activity: {
      subagents: [
        sw('toolu_sub1', 'Map public API of orochi-store', 'Explore', false, 'done', 110, 47, 4),
        sw('toolu_sub2', 'Find callers of derive_turn', 'Explore', false, 'running', 40, null, 2, 'Grep'),
        sw('toolu_sub3', 'Check the turn tests', 'general-purpose', false, 'running', 25, null, 1, 'Read'),
      ],
      background: [sw('toolu_bg1', 'Build the workspace in the background', 'cargo build --workspace', true, 'running', 35, null)],
    },
  });
  put('T9', { type: 'user_message', text: 'Check how cleanly the crates are layered. Use subagents to explore in parallel and build the workspace meanwhile.', queued: false }, ago(115));
  put('T9', { type: 'assistant_text', message_id: 'm9a', text: "I'll fan out two explorers and start a build in the background.", partial: false }, ago(112));
  put('T9', { type: 'tool_use', tool_use_id: 'toolu_sub1', name: 'Agent', input: { description: 'Map public API of orochi-store', subagent_type: 'Explore', prompt: 'List the pub items of crates/orochi-store and group them by responsibility.' } }, ago(110));
  put('T9', { type: 'subagent_text', parent_tool_use_id: 'toolu_sub1', text: 'Start from the module list, then the pub items of each.', thinking: true }, ago(109));
  put('T9', { type: 'tool_use', tool_use_id: 'n1', name: 'Glob', input: { pattern: 'crates/orochi-store/src/**/*.rs' }, parent_tool_use_id: 'toolu_sub1' }, ago(108));
  put('T9', { type: 'tool_result', tool_use_id: 'n1', ok: true, summary: '14 files', parent_tool_use_id: 'toolu_sub1' }, ago(107));
  put('T9', { type: 'tool_use', tool_use_id: 'n2', name: 'Grep', input: { pattern: 'pub fn', path: 'crates/orochi-store/src' }, parent_tool_use_id: 'toolu_sub1' }, ago(100));
  put('T9', { type: 'tool_result', tool_use_id: 'n2', ok: true, summary: '212 matches', parent_tool_use_id: 'toolu_sub1' }, ago(98));
  put('T9', { type: 'subagent_text', parent_tool_use_id: 'toolu_sub1', text: 'orochi-store exposes `Store` with **tasks**, **sessions**, **transcript**, **permissions**, **comments** and **rules** modules.' }, ago(48));
  put('T9', { type: 'tool_use', tool_use_id: 'toolu_sub2', name: 'Agent', input: { description: 'Find callers of derive_turn', subagent_type: 'Explore', prompt: 'Find every call site of derive_turn and say which crate it is in.' } }, ago(40));
  put('T9', { type: 'tool_use', tool_use_id: 'n3', name: 'Grep', input: { pattern: 'derive_turn', path: 'crates' }, parent_tool_use_id: 'toolu_sub2' }, ago(38));
  put('T9', { type: 'tool_result', tool_use_id: 'n3', ok: true, summary: 'crates/orochi-store/src/tasks.rs:150\ncrates/orochi-core/src/turn.rs:25', parent_tool_use_id: 'toolu_sub2' }, ago(37));
  put('T9', { type: 'subagent_text', parent_tool_use_id: 'toolu_sub2', text: 'Two hits. The store one is the real caller; reading it to confirm.' }, ago(30));
  put('T9', { type: 'tool_use', tool_use_id: 'toolu_sub3', name: 'Agent', input: { description: 'Check the turn tests', subagent_type: 'general-purpose', prompt: 'Read the tests of crates/orochi-core/src/turn.rs and list what derive_turn is tested for.' }, parent_tool_use_id: 'toolu_sub2' }, ago(25));
  put('T9', { type: 'subagent_text', parent_tool_use_id: 'toolu_sub3', text: 'Reading the test module of `turn.rs`.' }, ago(24));
  put('T9', { type: 'tool_use', tool_use_id: 'n5', name: 'Read', input: { file_path: 'crates/orochi-core/src/turn.rs' }, parent_tool_use_id: 'toolu_sub3' }, ago(23));
  put('T9', { type: 'tool_use', tool_use_id: 'n4', name: 'Read', input: { file_path: 'crates/orochi-store/src/tasks.rs' }, parent_tool_use_id: 'toolu_sub2' }, ago(20));
  put('T9', { type: 'tool_result', tool_use_id: 'toolu_sub1', ok: true, summary: 'orochi-store exposes Store with tasks, sessions, transcript, permissions, comments and rules modules.' }, ago(47));
  put('T9', { type: 'tool_use', tool_use_id: 'toolu_bg1', name: 'Bash', input: { command: 'cargo build --workspace', description: 'Build the workspace in the background', run_in_background: true } }, ago(35));
  put('T9', { type: 'tool_result', tool_use_id: 'toolu_bg1', ok: true, summary: 'Command running in background with ID: bg1. You will be notified when it completes.' }, ago(35));
  // A burst from its subtasks: messages and "subtask stopped" notices fold into one line.
  put('T9', { type: 'user_message', text: '[orochi: subtask "Fix flaky lease test" (task T12) stopped: needs your input (wants a go-ahead). A hint only, no need to answer; list_tasks or message_task if you need more.]', queued: false, steered: true, notice: 'subtask_stopped' }, ago(30));
  put('T9', { type: 'user_message', text: '[from task "Fix flaky lease test" (T12), another orochi task. Reply with message_task and task_id `T12` if it asks you something.]\n\nFound it: `release()` returns before the slot is back in the pool.\n\nI can add `wait_idle()` and drop the sleep from the test. OK to go ahead?', queued: false, steered: true, from_task: { task_id: 'T12', title: 'Fix flaky lease test' } }, ago(29));
  put('T9', { type: 'user_message', text: '[from task "Review my branch" (T11), another orochi task. Reply with message_task and task_id `T11` if it asks you something.]\n\nWhich branch did you want reviewed?', queued: false, steered: true, from_task: { task_id: 'T11', title: 'Review my branch' } }, ago(28));
  put('T9', { type: 'user_message', text: '[orochi: subtask "Review my branch" (task T11) stopped: needs approval. A hint only, no need to answer; list_tasks or message_task if you need more.]', queued: false, steered: true, notice: 'subtask_stopped' }, ago(27));
  put('T9', { type: 'tool_use', tool_use_id: 'toolu_mt1', name: 'mcp__orochi__message_task', input: { task_id: 'T12', message: 'Go ahead: add `wait_idle()` and drop the sleep.' } }, ago(25));
  put('T9', { type: 'tool_result', tool_use_id: 'toolu_mt1', ok: true, summary: 'Delivered to task "Fix flaky lease test" (task T12).' }, ago(25));
  put('T9', { type: 'assistant_text', message_id: 'm9b', text: 'Told the lease task to go ahead; waiting on the build.', partial: false }, ago(20));
  put('T9', { type: 'user_message', text: '[from task "Fix flaky lease test" (T12), another orochi task. Reply with message_task and task_id `T12` if it asks you something.]\n\nOn it.', queued: false, steered: true, from_task: { task_id: 'T12', title: 'Fix flaky lease test' } }, ago(15));
  versions['T9'] = { '0': {}, live: {} };
  // The second subagent finishes after a while, then the background build; the turn ends last.
  setTimeout(() => {
    push('T9', { type: 'tool_result', tool_use_id: 'n5', ok: true, summary: '96 lines', parent_tool_use_id: 'toolu_sub3' });
    push('T9', { type: 'subagent_text', parent_tool_use_id: 'toolu_sub3', text: 'Three tests: an empty session, one turn, and a resumed session.' });
    push('T9', { type: 'tool_result', tool_use_id: 'toolu_sub3', ok: true, summary: 'Three tests: an empty session, one turn, and a resumed session.', parent_tool_use_id: 'toolu_sub2' });
    push('T9', { type: 'tool_result', tool_use_id: 'n4', ok: true, summary: '210 lines', parent_tool_use_id: 'toolu_sub2' });
    push('T9', { type: 'subagent_text', parent_tool_use_id: 'toolu_sub2', text: 'derive_turn is called from orochi-store (`view_from_row`) and tested in orochi-core.' });
    push('T9', { type: 'tool_result', tool_use_id: 'toolu_sub2', ok: true, summary: 'derive_turn is called from orochi-store (view_from_row) and tested in orochi-core.' });
    const a = tasks['T9'].activity!;
    a.subagents = a.subagents.map((x) => (x.id === 'toolu_sub2' || x.id === 'toolu_sub3' ? { ...x, status: 'done', ended_at: now(), tool_uses: x.id === 'toolu_sub2' ? 3 : 1, current_tool: null } : x));
    setTask('T9', { activity: { ...a } });
  }, 45000);
  setTimeout(() => {
    const a = tasks['T9'].activity!;
    a.background = a.background.map((x) => ({ ...x, status: 'done', ended_at: now() }));
    setTask('T9', { activity: { ...a } });
    void (async () => {
      await stream('T9', 'Both explorers are done and the background build finished. The layering is clean: orochi-core has no dependencies on other crates, and orochi-store only uses it.');
      await finishTurn('T9');
    })();
  }, 75000);

  // G: the agent is idle but a background task is still running
  mkTask('T14', 'Watch the web build while I review', 'R2', 'mhauck/web-watch', 'me', 'idle', 300, {
    turn_count: 1, seen_turn: 0,
    activity: { subagents: [], background: [sw('toolu_bg2', 'Vite build in watch mode', 'npm run build -- --watch', true, 'running', 280, null)] },
  });
  put('T14', { type: 'user_message', text: 'Start the web build in watch mode so I can review the output as it changes.', queued: false }, ago(310));
  put('T14', { type: 'tool_use', tool_use_id: 'toolu_bg2', name: 'Bash', input: { command: 'npm run build -- --watch', description: 'Vite build in watch mode', run_in_background: true } }, ago(280));
  put('T14', { type: 'tool_result', tool_use_id: 'toolu_bg2', ok: true, summary: 'Command running in background with ID: bg2. You will be notified when it completes.' }, ago(280));
  put('T14', { type: 'assistant_text', message_id: 'm10', text: 'The build is running in the background in watch mode. Tell me when you want me to look at the output.', partial: false }, ago(275));
  versions['T14'] = { '0': {}, '1': {}, live: {} };

  // Background jobs' output files: a line every so often while the job runs (`background_output`).
  const bgLines: Record<string, string[]> = {
    'T9|toolu_bg1': ['   Compiling proc-macro2 v1.0.86', '   Compiling unicode-ident v1.0.12', '   Compiling serde v1.0.203', '   Compiling orochi-core v0.1.0', '   Compiling orochi-store v0.1.0', '   Compiling orochi-git v0.1.0', '   Compiling orochi-harness v0.1.0', '   Compiling orochi-daemon v0.1.0'],
    'T14|toolu_bg2': ['vite v6.0.0 building for production...', 'watching for file changes...', '✓ 412 modules transformed.', 'dist/index.html  0.62 kB', 'dist/assets/index.js  478.15 kB │ gzip: 156.44 kB', '✓ built in 612ms', 'build started...'],
  };
  for (const [k, lines] of Object.entries(bgLines)) {
    const [tid, id] = k.split('|');
    bgOut[k] = lines.slice(0, 2).join('\n') + '\n';
    let i = 2;
    const timer = setInterval(() => {
      const w = tasks[tid]?.activity?.background.find((x) => x.id === id);
      if (!w || w.status !== 'running') return clearInterval(timer);
      const data = `${lines[i++ % lines.length]}\n`;
      const offset = utf8Bytes(bgOut[k]);
      bgOut[k] += data;
      emit({ type: 'background_output', task_id: tid, id, offset, data, output_bytes: offset + utf8Bytes(data) });
    }, 1500);
  }

  // J: the agent ended its turn waiting for a go-ahead (orochi-status: needs_input)
  mkTask('T12', 'Fix flaky lease test', 'R1', 'mhauck/flaky-lease', 'me', 'waiting_input', 200, {
    parent_id: 'T9', turn_count: 1, seen_turn: 0, agent_status: 'needs_input', agent_status_reason: 'wants a go-ahead',
  });
  put('T12', { type: 'user_message', text: 'The lease test is flaky. Figure out why.', queued: false }, ago(260));
  put('T12', { type: 'assistant_text', message_id: 'm12', text: "The failure is a race between release and the next lease. I'd add a failing test first, then fix the release path.\n\nSay go and I'll start with the failing tests.", partial: false }, ago(205));
  put('T12', { type: 'agent_status', status: 'needs_input', reason: 'wants a go-ahead' }, ago(205));
  versions['T12'] = { '0': {}, '1': {}, live: {} };

  // L: finished work whose PR was merged (the daemon derives `merged` from the PR mirror)
  mkTask('T13', 'Cache the forge token', 'R1', 'mhauck/forge-token', 'nobody', 'idle', 9000, {
    pr_number: 455, turn_count: 2, seen_turn: 2, agent_status: 'done', status: 'merged',
  });
  put('T13', { type: 'user_message', text: 'Cache the forge token between polls.', queued: false }, ago(9600));
  put('T13', { type: 'assistant_text', message_id: 'm13', text: 'Done: the token is cached and refreshed on 401. The PR is open for review.', partial: false }, ago(9100));
  versions['T13'] = { '0': {}, '1': {}, live: {} };

  // K: the agent asks a multiple-choice question (AskUserQuestion)
  mkTask('T11', 'Review my branch', 'R1', 'mhauck/review-branch', 'me', 'waiting_permission', 60, { parent_id: 'T12', pending_permissions: 1, turn_count: 0, seen_turn: 0 });
  put('T11', { type: 'user_message', text: '/review-pr', queued: false }, ago(90));
  put('T11', { type: 'assistant_text', message_id: 'm11', text: "There's no PR checked out here and I couldn't tell which change you mean.", partial: false }, ago(70));
  const q11 = {
    questions: [
      { question: 'What should I review?', header: 'Target', multiSelect: false, options: [
        { label: 'A PR number', description: "Give me the PR number (type it in Other). I'll check out its branch in a worktree and review it." },
        { label: 'A local branch', description: "Give me the branch name (type it in Other). I'll switch to it and review it against its base." },
        { label: 'My uncommitted changes', description: 'Review the working tree as it is now.' },
      ] },
      { question: 'What should I focus on?', header: 'Focus', multiSelect: true, options: [
        { label: 'Correctness', description: 'Bugs, edge cases, error handling' },
        { label: 'Tests', description: 'Missing or weak coverage' },
        { label: 'Style', description: 'Naming and readability' },
      ] },
    ],
  };
  perms.P11 = { id: 'P11', task_id: 'T11', session_id: 'SES-T11', tool: 'AskUserQuestion', input: q11, requested_at: ago(60) };
  put('T11', { type: 'tool_use', tool_use_id: 'toolu_q11', name: 'AskUserQuestion', input: q11 }, ago(61));
  put('T11', { type: 'permission_prompt', permission_id: 'P11', tool: 'AskUserQuestion', input: q11, decision: null }, ago(60));
  versions['T11'] = { '0': {}, live: {} };
  // T5: the agent asks to plan first.
  perms.P5 = { id: 'P5', task_id: 'T5', session_id: 'SES-T5', tool: 'EnterPlanMode', input: {}, requested_at: ago(30) };
  put('T5', { type: 'tool_use', tool_use_id: 'toolu_ep5', name: 'EnterPlanMode', input: {} }, ago(31));
  put('T5', { type: 'permission_prompt', permission_id: 'P5', tool: 'EnterPlanMode', input: {}, decision: null }, ago(30));

  // ---------------- live script for T1 ----------------
  (async () => {
    // Running turn demo: nothing visible yet (indicator: "Thinking…"), then a thinking block, then text.
    await sleep(4000);
    await think('T1', 'Looking at the test: it sleeps 50ms and then asserts the lease order. If the release task has not run yet, the second lease sees the slot as still taken. So the real problem is that release is spawned and never awaited. A wait_idle() on the pool that joins the spawned release tasks would remove the need for the sleep.', 3500);
    await stream('T1', 'The test sleeps 50ms and assumes the release task has run by then. That is the race: `release` is spawned, not awaited. I will add a `wait_idle()` that resolves once all spawned release tasks complete, and use it in the test instead of the sleep.');
    const tu = id('toolu_');
    push('T1', { type: 'tool_use', tool_use_id: tu, name: 'Edit', input: { file_path: 'crates/orochi-daemon/tests/scheduler.rs', old_string: 'tokio::time::sleep(Duration::from_millis(50)).await;', new_string: 'pool.wait_idle().await;' } });
    await sleep(1200);
    versions['T1'].live = { 'crates/orochi-daemon/tests/scheduler.rs': D.SCHED_LIVE };
    emit({ type: 'diff_changed', task_id: 'T1' });
    push('T1', { type: 'tool_result', tool_use_id: tu, ok: true, summary: 'Edited crates/orochi-daemon/tests/scheduler.rs' });
    const tb = id('toolu_');
    push('T1', { type: 'tool_use', tool_use_id: tb, name: 'Bash', input: { command: 'cargo test -p orochi-daemon scheduler -- --test-threads=1 --nocapture' } });
    await sleep(6000); // long-running tool: indicator reads "Running Bash…"
    push('T1', { type: 'tool_result', tool_use_id: tb, ok: true, summary: 'test scheduler_leases_in_order ... ok\n\ntest result: ok. 1 passed; 0 failed' });
    await sleep(3000); // between tool result and next output: "Thinking…" again
    await stream('T1', 'Test passes 200/200 in a loop. Done: replaced the sleep with `wait_idle()`.');
    await finishTurn('T1');
  })();

  // ---------------- M3: PRs ----------------
  const prApi = createMockPrs({
    emit, repos, tasks,
    startTask(kind, title, repoId, prNumber, prompt) {
      const tid = id('T');
      const blank = !prompt;
      mkTask(tid, title, repoId, kind === 'review' ? `me/review-pr-${prNumber}` : `me/pr-${prNumber}`, blank ? 'me' : 'agent', blank ? 'idle' : 'running', 0, { kind, pr_number: prNumber });
      versions[tid] = { '0': {}, live: {} };
      emit({ type: 'task_updated', task: { ...tasks[tid] } });
      if (blank) {
        push(tid, { type: 'system', level: 'info', text: 'started without a first message; the session waits for yours' });
      } else {
        push(tid, { type: 'user_message', text: prompt, queued: false });
        void startSim(tid, prompt);
      }
      const t0 = { ...tasks[tid] };
      return t0;
    },
  });

  // ---------------- M4: rules ----------------
  const ruleApi = createMockRules();
  // ---------------- task report (docs/report.md) ----------------
  const reportApi = createMockReport(
    emit,
    (tid, text) => {
      const steered = tasks[tid]?.agent_state === 'running';
      push(tid, { type: 'user_message', text, queued: false, ...(steered ? { steered } : {}) });
      if (!steered) void reply(tid, 'report responses');
      return false;
    },
    (tid) => tasks[tid]?.title,
  );

  // ---------------- Api ----------------

  const get = (tid: string) => {
    const t = tasks[tid];
    if (!t) throw new ApiError(404, 'not_found', `task ${tid} not found`);
    return t;
  };

  function inbox(): InboxItem[] {
    const out: InboxItem[] = [];
    for (const t of Object.values(tasks)) {
      if (t.done_at || t.turn !== 'me' || isSnoozed(t)) continue;
      const pend = Object.values(perms).filter((x) => x.task_id === t.id);
      if (pend.length) {
        for (const x of pend) out.push({ id: `inb-${x.id}`, kind: 'permission', task_id: t.id, permission_id: x.id, title: `${x.tool}: ${t.title}`, since: x.requested_at, snoozed_until: null, group: 'agent_needs_me', pr: null, author: null, author_tags: [], reason: null });
      } else {
        const kind = t.agent_state === 'errored' ? 'error' : 'turn_finished';
        out.push({ id: `inb-${t.id}`, kind, task_id: t.id, permission_id: null, title: t.title, since: t.waiting_since ?? t.updated_at, snoozed_until: null, group: 'agent_needs_me', pr: null, author: null, author_tags: [], reason: null });
      }
    }
    out.sort((a, b) => (a.since < b.since ? -1 : 1));
    return [...out, ...prApi.inboxItems()];
  }

  function resolveVersion(tid: string, ref: string): Files {
    const v = versions[tid] ?? { '0': {}, live: {} };
    const t = tasks[tid];
    let key: string;
    if (ref === 'base') key = '0';
    else if (ref === 'live') key = 'live';
    else if (ref === 'seen') key = String(t.seen_turn ?? 0);
    else if (ref.startsWith('turn:')) key = ref.slice(5);
    else if (ref === 'head') key = String(headTurn(tid));
    else if (ref.startsWith('commit:')) {
      const sha = ref.slice(7);
      if (!/^[0-9a-f]{7,40}$/.test(sha)) throw new ApiError(400, 'bad_request', `bad ref ${ref}`);
      if (BASE_SHA.startsWith(sha)) key = '0';
      else {
        const k = Array.from({ length: headTurn(tid) }, (_, i) => i + 1).find((i) => commitSha(tid, i).startsWith(sha));
        if (k === undefined) throw new ApiError(404, 'not_found', `commit ${sha} not found`);
        key = String(k);
      }
    } else throw new ApiError(400, 'bad_request', `bad ref ${ref}`);
    if (key === 'live') return v.live;
    let n = Number(key);
    if (!Number.isInteger(n) || n < 0) throw new ApiError(400, 'bad_request', `bad ref ${ref}`);
    if (n > t.turn_count) throw new ApiError(404, 'not_found', `snapshot ${n} does not exist`);
    while (n > 0 && !v[String(n)]) n--;
    return v[String(n)] ?? v['0'];
  }

  return {
    ...(prApi as Required<typeof prApi>),
    ...(ruleApi as Required<typeof ruleApi>),
    ...reportApi,
    async drainStatus() {
      return { draining: false, since: null, running: 0 };
    },
    async claudeAuth() {
      return claudeStatus();
    },
    async claudeLoginStart(console) {
      claudeLogin = {
        id: `L${Date.now()}`, state: 'awaiting_code', console: !!console, started_at: new Date().toISOString(),
        url: 'https://claude.com/cai/oauth/authorize?code=true&state=mock',
      };
      emit({ type: 'claude_auth', status: claudeStatus() });
      return claudeStatus();
    },
    async claudeLoginCode(code, id) {
      const code_ = code.trim();
      if (!code_ || /\s/.test(code_)) throw new ApiError(400, 'bad_request', 'the code must be a single line without spaces');
      if (!claudeLogin) throw new ApiError(404, 'not_found', 'no login in progress');
      if (id && id !== claudeLogin.id) throw new ApiError(409, 'conflict', 'that login is no longer the current one; start a new one');
      if (claudeLogin.state !== 'awaiting_code') throw new ApiError(409, 'conflict', `the login is not waiting for a code (it is ${claudeLogin.state})`);
      if (/^\d+$/.test(code_)) throw new ApiError(400, 'bad_request', 'that code only signs your browser in: enter it in the tab where you typed your email, then authorize Claude Code there and paste the long code shown after that');
      if (!/^[^#]+#[^#]/.test(code_)) throw new ApiError(400, 'bad_request', 'the code looks incomplete: copy all of the long code shown after you authorize (it has a # in the middle)');
      // `bad#…` fails, like an expired code.
      const ok = !code_.startsWith('bad#');
      claudeLogin = { ...claudeLogin, state: ok ? 'succeeded' : 'failed', message: ok ? 'Login successful.' : "Login failed: That code wasn't accepted. It may be incomplete, expired, already used, or from an earlier sign-in attempt. Sign in again to get a new code." };
      if (ok) claudeAuth = { ...claudeAuth, logged_in: true, expired: false, rejected: null, auth_method: 'claude.ai', email: 'you@example.com', login_expires_at: new Date(Date.now() + 30 * 86_400_000).toISOString() };
      emit({ type: 'claude_auth', status: claudeStatus() });
      return claudeStatus();
    },
    async claudeLoginCancel() {
      claudeLogin = null;
      emit({ type: 'claude_auth', status: claudeStatus() });
      return claudeStatus();
    },
    async codexAuth() {
      return codexStatus();
    },
    async bazelPool() {
      return { ...bazelPool };
    },
    async builds(): Promise<BuildsStatus> {
      return { enabled: true, builds: [], total_memory_bytes: 16 * 2 ** 30, available_memory_bytes: 9 * 2 ** 30, pressure: 'normal' };
    },
    async bazelPoolInstall() {
      bazelPool = { ...bazelPool, state: 'idle', executor: '~/.local/share/orochi/bin/nativelink', message: null };
      emit({ type: 'bazel_pool', status: { ...bazelPool } });
      return { ...bazelPool };
    },
    async codexLoginStart(method) {
      const id = `L${Date.now()}`;
      codexLogin = {
        id, state: 'awaiting_sign_in', method: method ?? 'device_code', started_at: new Date().toISOString(),
        url: 'https://auth.openai.com/codex/device', user_code: method === 'browser' ? null : 'ABCD-1234',
      };
      setTimeout(() => {
        if (codexLogin?.id !== id) return;
        codexLogin = { ...codexLogin, state: 'succeeded', message: 'Signed in.' };
        codexAuth = { ...codexAuth, logged_in: true, auth_method: 'chatgpt', email: 'you@example.com', plan: 'plus' };
        emit({ type: 'codex_auth', status: codexStatus() });
      }, 4000);
      emit({ type: 'codex_auth', status: codexStatus() });
      return codexStatus();
    },
    async codexLoginCancel() {
      codexLogin = null;
      emit({ type: 'codex_auth', status: codexStatus() });
      return codexStatus();
    },
    async snoozeTask(tid, b) {
      const t = get(tid);
      if (t.done_at) throw new ApiError(409, 'conflict', 'task is done');
      if (b.until && Date.parse(b.until) <= Date.now()) throw new ApiError(400, 'bad_request', '`until` must be in the future');
      if (!b.until && !b.until_activity) throw new ApiError(400, 'bad_request', 'need `until` or `until_activity`');
      Object.assign(t, { snoozed_until: b.until ?? null, snooze_until_activity: !!b.until_activity });
      emit({ type: 'task_updated', task: { ...t } });
      emit({ type: 'inbox_changed' });
      return { ...t };
    },
    async unsnoozeTask(tid) {
      const t = get(tid);
      Object.assign(t, { snoozed_until: null, snooze_until_activity: false });
      emit({ type: 'task_updated', task: { ...t } });
      emit({ type: 'inbox_changed' });
      return { ...t };
    },
    async health() { return { ok: true, version: 'mock' }; },
    async listRepos() { return repos.map((r) => ({ ...r })); },
    async addRepo(url) {
      const known = repos.find((x) => x.remote_url === url);
      if (known && known.clone?.state !== 'failed') throw new ApiError(409, 'conflict', `repo ${url} already registered`);
      const name = url.replace(/\.git$/, '').split(/[/:]/).pop() ?? 'repo';
      const r = known ?? mkRepo(id('R'), name, `you/${name}`);
      r.remote_url = url;
      r.clone = { state: 'cloning', phase: 'clone', percent: 0, message: 'Receiving objects', started_at: new Date().toISOString() };
      if (!known) repos.push(r);
      emit({ type: 'repo_updated', repo: { ...r } });
      clones[r.id] = simulateClone(r, /fail/.test(url));
      return { repo: { ...r }, slots: [] };
    },
    async deleteRepo(rid, opts) {
      const r = repos.find((x) => x.id === rid);
      if (!r) throw new ApiError(404, 'not_found', 'no such repo');
      if (r.clone?.state === 'cloning') throw new ApiError(409, 'conflict', 'the repo is still cloning; wait for it to finish');
      const own = Object.values(tasks).filter((t) => t.repo_id === rid);
      const live = own.filter((t) => !t.archived_at).length;
      if (live) throw new ApiError(409, 'conflict', `the repo has ${live} task${live === 1 ? '' : 's'} that are not archived; archive or delete them first`);
      if (own.length && !opts?.force) throw new ApiError(409, 'conflict', `the repo has ${own.length} archived tasks; removing it deletes them (pass force)`);
      for (const t of own) {
        delete tasks[t.id];
        emit({ type: 'task_removed', task_id: t.id });
      }
      repos.splice(repos.indexOf(r), 1);
      emit({ type: 'repo_removed', repo_id: rid });
    },
    async renameRepo(rid, url) {
      const r = repos.find((x) => x.id === rid);
      if (!r) throw new ApiError(404, 'not_found', 'no such repo');
      if (repos.some((x) => x.id !== rid && x.remote_url === url)) throw new ApiError(409, 'conflict', `repo ${url} already registered`);
      const [owner, name] = url.replace(/\.git$/, '').split(/[/:]/).slice(-2);
      if (!owner || !name) throw new ApiError(400, 'bad_request', `invalid git URL ${url}`);
      Object.assign(r, { remote_url: url, name, full_name: `${owner}/${name}` });
      emit({ type: 'repo_updated', repo: { ...r } });
      return { ...r };
    },
    async moveRepo(rid, opts = {}) {
      const r = repos.find((x) => x.id === rid);
      if (!r) throw new ApiError(404, 'not_found', 'no such repo');
      if (r.clone) throw new ApiError(409, 'conflict', 'the repo is cloning (or its clone failed); it can only be moved once ready');
      const from = r.root_path;
      const to = opts.path ?? `~/code/${r.name}`;
      if (repos.some((x) => x.id !== rid && x.root_path === to)) throw new ApiError(409, 'conflict', `${to} overlaps the directory of another repo`);
      const moved = !opts.dry_run && to !== from;
      if (moved) {
        r.root_path = to;
        r.bare_path = `${to}/.bare`;
        emit({ type: 'repo_updated', repo: { ...r } });
      }
      return { repo: { ...r }, from, to, moved, dry_run: !!opts.dry_run, claude_projects_moved: 0, warnings: [] };
    },
    async discoverRepos() { return { imported: [], already_known: repos.length }; },
    async listSlots(rid) {
      return [0, 1, 2].map((i) => ({ id: `S${rid}${i}`, repo_id: rid, name: `0${i}`, path: `/wt/0${i}`, state: 'free' as const, leased_task: null, last_reset: null }));
    },
    async listBaseBranches(rid) {
      const r = repos.find((x) => x.id === rid);
      return { default_branch: r?.default_branch ?? 'main', branches: [r?.default_branch ?? 'main', 'feature/parser', 'release/1.2'] };
    },
    async getAgentRules(rid) {
      const text = agentRules[rid] ?? '';
      return { text, revision: mockRevision(text), path: `/src/${rid}/.orochi/AGENTS.md` };
    },
    async putAgentRules(rid, text, revision) {
      if (revision !== undefined && revision !== mockRevision(agentRules[rid] ?? '')) {
        throw new Error('the rules changed since you opened them; open them again');
      }
      agentRules[rid] = text.trim() ? `${text.trimEnd()}\n` : '';
      const now = agentRules[rid];
      return { text: now, revision: mockRevision(now), path: `/src/${rid}/.orochi/AGENTS.md` };
    },
    async listTasks(q: TaskQuery = {}) {
      return Object.values(tasks)
        .filter((t) => (q.archived === 'true' ? !!t.archived_at : q.archived === 'all' ? true : !t.archived_at && (q.include_done || !t.done_at)) && (!q.repo_id || t.repo_id === q.repo_id) && (!q.turn || t.turn === q.turn))
        .sort((a, b) => (a.updated_at < b.updated_at ? 1 : -1))
        .map((t) => ({ ...t }));
    },
    async createTask(r) {
      const title = r.title || r.prompt.split('\n')[0].slice(0, 60);
      const tid = id('T');
      const settings = validateMockSettings(r);
      mkTask(tid, title, r.repo_id, `me/${title.toLowerCase().replace(/[^a-z0-9]+/g, '-').slice(0, 30)}`, 'agent', 'running', 0, { kind: r.kind ?? 'work', ...settings });
      versions[tid] = { '0': {}, live: {} };
      const attachments = (r.attachments ?? []).map((aid) => {
        const b = attachmentBlobs[aid];
        return { id: aid, media_type: b?.type ?? '', size: b?.size ?? 0 };
      });
      push(tid, { type: 'user_message', text: r.prompt, queued: false, ...(attachments.length ? { attachments } : {}) });
      const cloning = repos.find((x) => x.id === r.repo_id)?.clone;
      if (cloning?.state === 'failed') throw new ApiError(400, 'bad_request', 'the repo clone failed; retry or remove it');
      if (cloning) {
        // Waits for the background clone, then starts like any task.
        setTask(tid, { starting: 'clone', slot_id: null, slot_name: null, agent_state: null, turn: 'agent' });
        const first = { ...tasks[tid] };
        void clones[r.repo_id]?.then((ok) => {
          if (ok) void startSim(tid, r.prompt);
          else setTask(tid, { starting: undefined, agent_state: 'errored', agent_status_reason: 'the repo clone failed' } as never);
        });
        return first;
      }
      if (r.kind === 'review') {
        tasks[tid].starting = 'worktree';
        tasks[tid].agent_state = null;
        tasks[tid].slot_id = null;
        emit({ type: 'task_updated', task: { ...tasks[tid] } });
        const first = { ...tasks[tid] };
        void startSim(tid, r.prompt);
        return first;
      }
      emit({ type: 'task_updated', task: { ...tasks[tid] } });
      void reply(tid, r.prompt);
      return { ...tasks[tid] };
    },
    async getTask(tid) { return { ...get(tid) }; },
    async whoami() { return { ...FULL_WHOAMI }; },
    async options() { return structuredClone(MOCK_OPTIONS); },
    async updateTaskSettings(tid, body) {
      const t = get(tid);
      const { title, auto_resume, base_branch, parent_id, ...rest } = body;
      if (parent_id !== undefined) {
        if (parent_id === tid) throw new ApiError(400, 'bad_request', 'a task cannot be its own parent');
        for (let p = parent_id ? tasks[parent_id] : null; p; p = p.parent_id ? tasks[p.parent_id] : null) {
          if (p.id === tid) throw new ApiError(400, 'bad_request', 'that task is grouped under this one');
        }
        t.parent_id = parent_id || null;
        if (base_branch === undefined && title === undefined && auto_resume === undefined && !Object.keys(rest).length) {
          setTask(tid, {});
          return { ...t };
        }
      }
      if (base_branch !== undefined) {
        t.base_branch = base_branch || null;
        if (title === undefined && auto_resume === undefined && !Object.keys(rest).length) {
          setTask(tid, {});
          return { ...t };
        }
      }
      if (auto_resume !== undefined) {
        if (auto_resume === null) delete t.auto_resume;
        else t.auto_resume = auto_resume;
        t.auto_resume_on_limit = auto_resume ?? true;
        if (auto_resume === false) delete t.limit_resume_at;
        if (title === undefined && !Object.keys(rest).length) {
          setTask(tid, {});
          return { ...t };
        }
      }
      let newTitle: string | undefined;
      if (title !== undefined) {
        const c = cleanTitle(String(title));
        if (!c.ok) throw new ApiError(400, 'bad_request', c.error.toLowerCase());
        newTitle = c.title;
      }
      if (t.done_at && Object.keys(rest).length) throw new ApiError(409, 'conflict', `task ${tid} is done`);
      if (newTitle !== undefined) {
        t.title = newTitle;
        if (!Object.keys(rest).length) {
          setTask(tid, {});
          return { ...t };
        }
      }
      const clean = validateMockSettings(rest);
      if (clean.model && t.harness && vendorOf(clean.model) !== vendorOfHarness(t.harness)) {
        throw new ApiError(400, 'bad_request', `this task already ran on ${t.harness}; a ${vendorOf(clean.model)} model needs a new task`);
      }
      Object.assign(t, clean);
      for (const k of ['permission_mode', 'model', 'effort'] as const) if (t[k] == null) delete t[k];
      t.effective = mockEffective(t);
      if (t.agent_state !== 'running') push(tid, { type: 'system', level: 'info', text: 'settings changed; applies from the next message' });
      setTask(tid, {});
      return { ...t };
    },
    async uploadAttachment(tid, file, name) {
      get(tid);
      return this.uploadNewAttachment(file, name);
    },
    async uploadNewAttachment(file, name) {
      if (!file.size) throw new ApiError(400, 'bad_request', 'empty attachment');
      if (file.size > 50 * 1024 * 1024) throw new ApiError(400, 'bad_request', 'attachment too large (max 50 MB for files)');
      const ref: AttachmentRef = { id: id('ATT'), media_type: file.type || 'application/octet-stream', size: file.size, ...(name ? { name } : {}) };
      attachmentBlobs[ref.id] = file;
      return ref;
    },
    async fetchAttachment(tid, attId) {
      get(tid);
      const b =
        attachmentBlobs[attId] ??
        (attId.startsWith('MOCKATT') ? mockImage(attId) : attId.startsWith('MOCKFILE') ? new Blob(['%PDF-1.4 mock'], { type: 'application/pdf' }) : null);
      if (!b) throw new ApiError(404, 'not_found', 'attachment not found');
      return b;
    },
    async sendMessage(tid, text, steer, attachmentIds, pastedSpans) {
      const t = get(tid);
      const running = t.agent_state === 'running';
      if (!text.trim() && !attachmentIds?.length) throw new ApiError(400, 'bad_request', 'text must not be empty');
      const attachments: AttachmentRef[] = (attachmentIds ?? []).map((aid) => {
        const b = attachmentBlobs[aid] ?? (aid.startsWith('MOCKATT') ? mockImage(aid) : null);
        if (!b) throw new ApiError(400, 'bad_request', `unknown attachment "${aid}" for this task`);
        return { id: aid, media_type: b.type, size: b.size, ...(b instanceof File && b.name ? { name: b.name } : {}) };
      });
      const att = { ...(attachments.length ? { attachments } : {}), ...(pastedSpans?.length ? { pasted: pastedSpans } : {}) };
      if (running && steer) {
        // Written straight to the agent: joins the running turn, cannot be withdrawn.
        const entry = push(tid, { type: 'user_message', text, queued: false, steered: true, ...att });
        return { queued: false, entry };
      }
      const queued = running;
      const entry = push(tid, { type: 'user_message', text, queued, ...att });
      if (queued) (held[tid] ??= []).push(entry.seq);
      else void reply(tid, text);
      return { queued, entry };
    },
    async completions(tid) {
      get(tid);
      return mockCompletions('session');
    },
    async repoCompletions(repoId) {
      if (repoId && !repos.some((r) => r.id === repoId)) throw new Error('not found');
      return mockCompletions(repoId ? 'repo' : 'scan', !repoId);
    },
    async interrupt(tid) {
      const t = get(tid);
      const restored = withdrawHeld(tid, held[tid] ?? [], 'interrupt');
      held[tid] = [];
      if (t.agent_state === 'running') {
        gens[tid] = (gens[tid] ?? 0) + 1; // stops the simulated reply
        const last = transcripts[tid][transcripts[tid].length - 1];
        if (last?.type === 'assistant_text' && last.partial) {
          last.partial = false;
          emit({ type: 'transcript_appended', entry: { ...last } });
        }
        push(tid, { type: 'system', level: 'info', text: 'turn interrupted' });
        setTask(tid, { agent_state: 'idle', turn: 'me' });
      }
      return { ok: true, restored };
    },
    async backgroundOutput(tid, subworkId) {
      const t = get(tid);
      const data = bgOut[`${tid}|${subworkId}`];
      if (data === undefined) throw new ApiError(404, 'not_found', `no output recorded for background job ${subworkId}`);
      const running = !!t.activity?.background.some((x) => x.id === subworkId && x.status === 'running');
      return { offset: 0, data, output_bytes: utf8Bytes(data), running };
    },
    async stopActivity(tid, subworkId) {
      const t = get(tid);
      const w = [...(t.activity?.subagents ?? []), ...(t.activity?.background ?? [])].find((x) => x.id === subworkId && x.status === 'running');
      if (!w) throw new Error('not found');
      w.status = 'stopped';
      w.ended_at = new Date().toISOString();
      setTask(tid, { activity: t.activity });
      return { ok: true };
    },
    async background(tid, toolUseId) {
      const t = get(tid);
      const fg = t.agent_state === 'running' ? foregroundCalls(transcripts[tid], t.activity) : [];
      if (toolUseId && !fg.includes(toolUseId)) throw new ApiError(404, 'not_found', `${toolUseId} is not running in the foreground`);
      if (!fg.length) throw new ApiError(409, 'conflict', 'nothing is running in the foreground');
      const activity = t.activity ?? { subagents: [], background: [] };
      for (const id of toolUseId ? [toolUseId] : fg) {
        const use = transcripts[tid].find((e) => e.type === 'tool_use' && e.tool_use_id === id);
        if (use?.type !== 'tool_use') continue;
        const input = (use.input ?? {}) as { command?: string; description?: string };
        if (use.name === 'Bash') {
          activity.background.push({ id, label: input.description ?? 'command', detail: input.command, backgrounded: true, status: 'running', started_at: use.ts, tool_uses: 0 });
          push(tid, { type: 'tool_result', tool_use_id: id, ok: true, summary: `Command was manually backgrounded by user with ID: ${id}.` });
        } else {
          const w = activity.subagents.find((x) => x.id === id);
          if (w) w.backgrounded = true;
        }
      }
      setTask(tid, { activity });
      return { ok: true };
    },
    async runShell(tid, command) {
      const t = get(tid);
      if (t.done_at) throw new ApiError(409, 'conflict', `task ${tid} is done`);
      if (!t.slot_id) throw new ApiError(409, 'conflict', 'the task has no worktree yet, so there is nowhere to run the command');
      const cmd = command.trim();
      if (!cmd) throw new ApiError(400, 'bad_request', 'command is empty');
      const run = put(tid, {
        type: 'shell_run', session_id: null, run_id: id('SH-'), command: cmd, cwd: `/Users/me/src/wt/${t.slot_name ?? '00'}`,
        status: 'running', started_at: now(), finished_at: null, exit_code: null, signal: null, output: '', output_bytes: 0, omitted_bytes: 0,
      }) as Extract<TranscriptEntry, { type: 'shell_run' }>;
      emit({ type: 'transcript_appended', entry: { ...run } });
      shellRuns[run.run_id] = { tid, stop: false };
      void (async () => {
        // Demo output: a few lines over ~2s (`sleep` makes it run until stopped).
        const lines = /\bsleep\b/.test(cmd)
          ? Array.from({ length: 300 }, (_, i) => `tick ${i + 1}`)
          : [`$ ${cmd}`, 'Compiling orochi-cli v0.1.0', 'warning: unused import: `std::fs`', 'Finished `dev` profile in 1.84s', 'ok'];
        for (const l of lines) {
          await sleep(/\bsleep\b/.test(cmd) ? 1000 : 350);
          if (shellRuns[run.run_id].stop) break;
          const data = l + '\n';
          const offset = run.output_bytes;
          run.output += data;
          run.output_bytes += data.length;
          emit({ type: 'shell_output', task_id: tid, seq: run.seq, run_id: run.run_id, offset, data, output_bytes: run.output_bytes });
        }
        const stopped = shellRuns[run.run_id].stop;
        Object.assign(run, { status: stopped ? 'killed' : 'exited', finished_at: now(), exit_code: stopped ? null : /fail|false/.test(cmd) ? 1 : 0, signal: stopped ? 15 : null });
        delete shellRuns[run.run_id];
        emit({ type: 'transcript_appended', entry: { ...run } });
      })();
      return { entry: { ...run } };
    },
    async killShell(tid, runId) {
      get(tid);
      const r = shellRuns[runId];
      if (r) r.stop = true;
      await sleep(400);
      const e = transcripts[tid].find((x) => x.type === 'shell_run' && x.run_id === runId);
      if (!e) throw new ApiError(404, 'not_found', `shell run ${runId} not found`);
      return { entry: { ...e } };
    },
    async withdrawMessage(tid, seq) {
      get(tid);
      const list = held[tid] ?? [];
      if (!list.includes(seq)) throw new ApiError(409, 'conflict', 'message is not queued (already delivered or withdrawn)');
      held[tid] = list.filter((x) => x !== seq);
      return { restored: withdrawHeld(tid, [seq], 'withdraw') };
    },
    async steerQueuedMessage(tid, seq) {
      get(tid);
      const list = held[tid] ?? [];
      const e = transcripts[tid].find((x) => x.seq === seq);
      if (!list.includes(seq) || !e || e.type !== 'user_message') throw new ApiError(409, 'conflict', 'message is not queued (already delivered or withdrawn)');
      held[tid] = list.filter((x) => x !== seq);
      e.queued = false;
      e.steered = true;
      emit({ type: 'transcript_appended', entry: { ...e } });
      return { queued: false, entry: { ...e } };
    },
    async archiveTask(tid, _force, children) {
      const t = get(tid);
      if (!t.done_at) {
        await new Promise((r) => setTimeout(r, 1200)); // a real daemon stops the agent and resets the worktree
      }
      const ids = [tid];
      for (let i = 0; children && i < ids.length; i++) {
        for (const c of Object.values(tasks)) if (c.parent_id === ids[i] && !c.archived_at && !ids.includes(c.id)) ids.push(c.id);
      }
      for (const id of ids) {
        const x = get(id);
        if (!x.done_at) setTask(id, { done_at: now(), turn: 'nobody', agent_state: 'stopped', slot_id: null });
        setTask(id, { archived_at: x.archived_at ?? now() });
      }
      return { ...tasks[tid] };
    },
    async unarchiveTask(tid) {
      const t = get(tid);
      setTask(tid, { archived_at: null, done_at: null, ...(t.done_at ? { turn: 'me', agent_state: 'idle' } : {}) });
      return { ...tasks[tid] };
    },
    async deleteTask(tid, dryRun) {
      const t = get(tid);
      if (!t.done_at) throw new ApiError(409, 'conflict', `task ${tid} is not done; archive it first, then delete it`);
      const pushed = tid === 'T7';
      const summary: TaskDeleteSummary = {
        task_id: tid, title: t.title, dry_run: dryRun, sessions: 1, turns: t.turn_count,
        transcript_entries: transcripts[tid].length, comments: (comments[tid] ?? []).length, permissions: 0, snapshot_refs: t.turn_count,
        branch: t.branch
          ? pushed
            ? { name: t.branch, action: 'deleted', reason: `fully pushed to origin/${t.branch}` }
            : { name: t.branch, action: 'kept', reason: 'has unpushed commits' }
          : { name: null, action: 'none', reason: null },
        audit_kept: true,
      };
      if (!dryRun) {
        delete tasks[tid];
        emit({ type: 'task_removed', task_id: tid });
        emit({ type: 'inbox_changed' });
      }
      return summary;
    },
    async markSeen(tid) {
      const t = get(tid);
      t.seen_turn = t.turn_count;
      return { seen_turn: t.turn_count };
    },
    async transcript(tid, after = 0, limit = 500) {
      get(tid);
      const entries = transcripts[tid].filter((e) => e.seq > after).slice(0, limit).map((e) => ({ ...e }));
      return { entries, last_seq: transcripts[tid].length };
    },
    async listPermissions() { return Object.values(perms).map((x) => ({ ...x })); },
    async decidePermission(pid, body: { decision: Decision; message?: string; answers?: Record<string, string> }) {
      const x = perms[pid];
      if (!x) throw new ApiError(404, 'not_found', `permission ${pid} not found`);
      delete perms[pid];
      const e = transcripts[x.task_id].find((q) => q.type === 'permission_prompt' && q.permission_id === pid);
      if (e && e.type === 'permission_prompt') {
        e.decision = body.decision;
        if (body.answers) e.input = { ...(e.input as object), answers: body.answers };
        emit({ type: 'transcript_appended', entry: { ...e } });
      }
      emit({ type: 'permission_resolved', permission_id: pid, task_id: x.task_id, decision: body.decision });
      const left = Object.values(perms).filter((q) => q.task_id === x.task_id).length;
      setTask(x.task_id, { pending_permissions: left, agent_state: left ? 'waiting_permission' : 'running', turn: left ? 'me' : 'agent' });
      if (!left) {
        void (async () => {
          await sleep(800);
          if (body.answers) {
            const picked = Object.entries(body.answers).map(([q, a]) => `${q} ${a}`).join('; ');
            push(x.task_id, { type: 'tool_result', tool_use_id: 'toolu_q11', ok: true, summary: `User has answered your questions: ${picked}` });
            await stream(x.task_id, `Thanks. Going with: ${Object.values(body.answers).join(' / ')}.`);
          } else if (body.decision === 'allow') {
            const tu = id('toolu_');
            push(x.task_id, { type: 'tool_use', tool_use_id: tu, name: x.tool, input: x.input });
            await sleep(1200);
            push(x.task_id, { type: 'tool_result', tool_use_id: tu, ok: true, summary: 'Test Files  1 passed (1)\n     Tests  6 passed (6)' });
            await stream(x.task_id, 'All 6 tests pass, including the new backoff timing tests.');
          } else {
            await stream(x.task_id, `Understood, I will not run that. ${body.message ?? ''}`);
          }
          await finishTurn(x.task_id);
        })();
      }
      return { ok: true };
    },
    async inbox() { return inbox(); },
    async turns(tid) { get(tid); return turns[tid].map((x) => ({ ...x })); },
    async rewind(tid, seq, restore) {
      const t = get(tid);
      if (t.done_at) throw new ApiError(409, 'conflict', `task ${tid} is done`);
      if (t.agent_state === 'running') throw new ApiError(409, 'conflict', 'the agent is working: interrupt it first');
      const list = transcripts[tid];
      const msg = list.find((e) => e.seq === seq);
      if (!msg) throw new ApiError(404, 'not_found', `no transcript entry ${seq}`);
      if (msg.type !== 'user_message' || msg.queued || msg.withdrawn || msg.steered) throw new ApiError(400, 'bad_request', 'not a message the conversation can go back to');
      if (isRewound(seq, rewindsOf(list))) throw new ApiError(400, 'bad_request', 'this message was already rewound; fork from it instead');
      const before = turns[tid].filter((x) => !x.rewound && x.created_at <= msg.ts);
      const turn = before.length ? before[before.length - 1].n : 0;
      const code = restore !== 'conversation' && !!t.slot_id;
      if (restore === 'code') {
        const entry = push(tid, { type: 'system', level: 'info', text: `restored the files to ${turn ? `turn ${turn}` : 'the start'} (before message ${seq}); the conversation goes on` });
        return { entry, turn, code };
      }
      for (const x of turns[tid]) if (x.n > turn) x.rewound = true;
      const entry = push(tid, { type: 'rewind', from_seq: seq, to_seq: list.length, turn, code });
      setTask(tid, { agent_state: 'idle', turn: 'me' });
      return { entry, restored: { seq, text: msg.text }, turn, code };
    },
    async fork(tid, seq, title) {
      const src = get(tid);
      const list = transcripts[tid];
      const msg = seq === undefined ? undefined : list.find((e) => e.seq === seq);
      if (seq !== undefined && msg?.type !== 'user_message') throw new ApiError(400, 'bad_request', 'not a message the conversation can go back to');
      const upTo = seq ?? list.length + 1;
      // The conversation path to the point: earlier entries minus ranges rewound before it.
      const dead = rewindsOf(list).filter((r) => r.seq < upTo);
      const nid = id('T');
      mkTask(nid, title || `${src.title} (fork)`, src.repo_id, `me/task-${nid.slice(-8).toLowerCase()}`, 'me', 'idle', 0, { kind: src.kind });
      versions[nid] = { '0': {}, live: {} };
      for (const e of list) {
        if (e.seq >= upTo || e.type === 'rewind' || e.type === 'shell_run' || dead.some((r) => r.from_seq <= e.seq && e.seq <= r.to_seq)) continue;
        const { seq: _s, task_id: _t, ...rest } = e as unknown as Record<string, unknown>;
        put(nid, rest, e.ts);
      }
      put(nid, { type: 'system', level: 'info', text: `forked from "${src.title}" ${seq === undefined ? 'at its latest point' : `before message ${seq}`}; the conversation continues from there` });
      push(tid, { type: 'system', level: 'info', text: `forked into "${tasks[nid].title}"` });
      emit({ type: 'task_updated', task: { ...tasks[nid] } });
      emit({ type: 'inbox_changed' });
      return { task: { ...tasks[nid] }, restored: msg?.type === 'user_message' ? { seq: msg.seq, text: msg.text } : undefined };
    },
    async taskBranches(tid) {
      const t = get(tid);
      if (!t.branch) return [];
      const at = t.updated_at;
      return [{ branch: t.branch, pr_number: t.pr_number, current: true, first_seen: t.created_at, last_seen: at, pr: null }];
    },
    async diff(tid, q = {}) {
      const t = get(tid);
      const from = q.from ?? 'base';
      const to = q.to ?? 'live';
      const a = resolveVersion(tid, from);
      const b = resolveVersion(tid, to);
      const files = diffOf(a, b, q.paths);
      const res: DiffResponse = {
        task_id: t.id, from, to, from_commit: 'a1b2c3d', to_commit: to === 'live' ? null : (to.startsWith('turn:') ? (turns[tid][Number(to.slice(5)) - 1]?.snapshot_ref ?? 'e4f5a6b') : 'e4f5a6b'),
        stats: { files: files.length, additions: files.reduce((s, f) => s + f.additions, 0), deletions: files.reduce((s, f) => s + f.deletions, 0) },
        files,
      };
      await sleep(80);
      return res;
    },
    async commits(tid) {
      const t = get(tid);
      const v = versions[tid];
      const n = v ? headTurn(tid) : 0;
      const ts = turns[tid] ?? [];
      const commits = Array.from({ length: n }, (_, i) => {
        const k = i + 1;
        return {
          sha: commitSha(tid, k), short: commitSha(tid, k).slice(0, 7), parent: k === 1 ? BASE_SHA : commitSha(tid, k - 1),
          subject: COMMIT_SUBJECTS[i] ?? `Commit ${k}`, author: 'claude', committed_at: ts[i]?.created_at ?? t.updated_at,
          stats: statsOf(diffOf(resolveVersion(tid, `turn:${k - 1}`), resolveVersion(tid, `turn:${k}`))),
        };
      });
      const unc = v ? statsOf(diffOf(resolveVersion(tid, 'head'), v.live)) : null;
      await sleep(60);
      return { base_commit: BASE_SHA, head_commit: n ? commitSha(tid, n) : BASE_SHA, commits, uncommitted: unc && unc.files ? unc : null };
    },
    async fileLines(tid, q) {
      get(tid);
      const text = resolveVersion(tid, q.rev ?? 'live')[q.path] ?? '';
      const all = text === '' ? [] : text.replace(/\n$/, '').split('\n');
      const start = Math.max(1, q.start ?? 1);
      await sleep(40);
      return { lines: all.slice(start - 1, q.end ?? all.length), total: all.length };
    },
    async listComments(tid, status) {
      get(tid);
      return (comments[tid] ?? []).filter((c) => !status || c.status === status).map((c) => ({ ...c, quote: [...c.quote] }));
    },
    async createComment(tid, req) {
      get(tid);
      if (!req.body.trim()) throw new ApiError(400, 'bad_request', 'comment body is empty');
      const parent = req.reply_to ? (comments[tid] ?? []).find((c) => c.id === req.reply_to) : undefined;
      if (req.reply_to && !parent) throw new ApiError(404, 'not_found', `comment ${req.reply_to} not found`);
      let a: CommentAnchor, quote: string[], report_item: string | null = null;
      if (req.report_item !== undefined) {
        const it = reportApi.itemOf(tid, req.report_item);
        if (parent && parent.report_item !== it.id) throw new ApiError(400, 'bad_request', 'reply_to is a comment on something else');
        a = { snapshot: 'live', turn: null, path: '', start_line: 1, end_line: 1, side: 'new' };
        quote = parent ? [...parent.quote] : [it.title];
        report_item = it.id;
      } else {
        a = req.anchor;
        quote = req.quote;
        if (a.start_line < 1 || a.end_line < a.start_line || quote.length !== a.end_line - a.start_line + 1)
          throw new ApiError(400, 'bad_request', 'quote does not match the line range');
        if (parent?.report_item) throw new ApiError(400, 'bad_request', 'a reply to a comment on a report item is on that item');
      }
      const c: Comment = {
        id: id('C'), task_id: tid, anchor: { ...a }, quote: [...quote], body: req.body.trim(), status: 'pending',
        reply_to: req.reply_to ?? null, author: 'user', created_at: now(), sent_at: null, sent_in_turn: null, outdated: false,
        lines_changed_since_sent: false, current_start_line: a.start_line, current_end_line: a.end_line, report_item, reactions: [],
      };
      (comments[tid] ??= []).push(c);
      emit({ type: 'comment_created', comment: { ...c } });
      return { ...c };
    },
    async updateComment(tid, cid, patch) {
      get(tid);
      const c = (comments[tid] ?? []).find((x) => x.id === cid);
      if (!c) throw new ApiError(404, 'not_found', `comment ${cid} not found`);
      if (patch.body !== undefined) {
        if (c.status !== 'pending') throw new ApiError(409, 'conflict', 'only pending comments can be edited');
        if (!patch.body.trim()) throw new ApiError(400, 'bad_request', 'comment body is empty');
        c.body = patch.body.trim();
      }
      if (patch.reactions) {
        const rs = patch.reactions.map((r) => r.trim());
        if (rs.some((r) => !r || /\s/.test(r) || r.length > 64) || rs.length > 20) throw new ApiError(400, 'bad_request', 'not a reaction');
        c.reactions = [...new Set(rs)];
      }
      if (patch.status === 'resolved') c.status = 'resolved';
      else if (patch.status === 'sent') {
        if (c.status !== 'resolved' || !c.sent_at) throw new ApiError(409, 'conflict', 'only a resolved, previously sent comment can be reopened');
        c.status = 'sent';
      } else if (patch.status === 'pending' && c.status !== 'pending') throw new ApiError(409, 'conflict', 'use /send to send comments');
      emit({ type: 'comment_updated', comment: { ...c } });
      return { ...c };
    },
    async deleteComment(tid, cid) {
      get(tid);
      const c = (comments[tid] ?? []).find((x) => x.id === cid);
      if (!c) throw new ApiError(404, 'not_found', `comment ${cid} not found`);
      if (c.status !== 'pending') throw new ApiError(409, 'conflict', 'only pending comments can be deleted; resolve it instead');
      comments[tid] = comments[tid].filter((x) => x.id !== cid);
      emit({ type: 'comment_deleted', task_id: tid, comment_id: cid });
    },
    async sendComments(tid, r) {
      const t = get(tid);
      const all = comments[tid] ?? [];
      const picked = r.comment_ids ? r.comment_ids.map((i) => all.find((c) => c.id === i)) : all.filter((c) => c.status === 'pending');
      if (picked.some((c) => !c || c.status !== 'pending')) throw new ApiError(409, 'conflict', 'every comment must be a pending comment of this task');
      if (picked.length === 0) throw new ApiError(400, 'bad_request', 'no pending comments');
      const sorted = sortForSend(picked as Comment[]);
      const message_text = composeMessage(sorted, r.note, t.base_commit);
      // Sent as a steer: mid-turn it joins the running turn (not held, not withdrawable).
      const steered = t.agent_state === 'running';
      const queued = false;
      const entry = push(tid, { type: 'user_message', text: message_text, queued, ...(steered ? { steered } : {}) });
      const sentAt = now();
      for (const c of sorted) Object.assign(c, { status: 'sent', sent_at: sentAt, sent_in_turn: t.turn_count + 1 });
      emit({ type: 'comments_sent', task_id: tid, comment_ids: sorted.map((c) => c.id), comments: sorted.map((c) => ({ ...c })), message_text, queued });
      if (!steered) void reply(tid, 'review comments');
      return { message_text, comment_ids: sorted.map((c) => c.id), queued, entry: { ...entry } };
    },
    async usage() {
      const z = { input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cache_creation_tokens: 0, cost_usd: 0 };
      const hours = (h: number) => new Date(Date.now() + h * 3_600_000).toISOString();
      const today = new Date().toISOString().slice(0, 10);
      return {
        days: [{ ...z, date: today, sessions: 3, cost_usd: 2.14 }],
        total: { ...z, cost_usd: 2.14 },
        limits: {
          five_hour: { utilization: 0.37, resets_at: hours(2.4), status: 'allowed' },
          seven_day: { utilization: 0.62, resets_at: hours(71), status: 'allowed' },
          using_overage: false,
          updated_at: new Date().toISOString(),
        },
      };
    },
    connectEvents(h) {
      handlers.add(h);
      queueMicrotask(() => {
        h.onOpen();
        h.onEvent({ type: 'hello', version: 'mock' });
      });
      return () => handlers.delete(h);
    },
  };
}
