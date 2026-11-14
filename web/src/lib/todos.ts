// The agent's own task list, derived from its built-in tool calls in the transcript:
//   - TodoWrite { todos: [{ content, status, activeForm }] }  (the whole list every call), or
//     orochi's own `mcp__orochi__todo_write` with the same input (headless sessions have no TodoWrite)
//   - TaskCreate { subject, description, activeForm? }        (result: "Task #<id> created successfully: ...")
//     TaskUpdate { taskId, status?, subject?, activeForm? }   (status "deleted" removes it)
// A list whose items are all completed, or an empty one, is cleared (nothing to show).
// Only the main agent's calls count (a subagent's have `parent_tool_use_id`). Whichever tool
// family was used last wins. Failed calls change nothing.

import type { TranscriptEntry } from './types';

export type TodoStatus = 'pending' | 'in_progress' | 'completed';

export interface Todo {
  key: string;
  /** Imperative form ("Run tests"). */
  title: string;
  /** Present continuous form shown while in progress ("Running tests"), when given. */
  active?: string;
  status: TodoStatus;
}

export interface TodoList {
  items: Todo[];
  done: number;
  /** Seq of the last call that changed the list (to notice updates). */
  seq: number;
}

/** TodoWrite, or orochi's MCP stand-in for it (same input). */
export const isTodoWriteTool = (name: string) => name === 'TodoWrite' || name === 'mcp__orochi__todo_write';

type Use = Extract<TranscriptEntry, { type: 'tool_use' }>;
type Result = Extract<TranscriptEntry, { type: 'tool_result' }>;

const STATUSES: readonly string[] = ['pending', 'in_progress', 'completed'];
const str = (v: unknown) => (typeof v === 'string' && v.trim() ? v.trim() : undefined);
const asStatus = (v: unknown): TodoStatus | undefined => (typeof v === 'string' && STATUSES.includes(v) ? (v as TodoStatus) : undefined);

export function todosOf(entries: readonly TranscriptEntry[] | undefined): TodoList | null {
  if (!entries?.length) return null;
  const results = new Map<string, Result>();
  for (const e of entries) if (e.type === 'tool_result' && !e.parent_tool_use_id) results.set(e.tool_use_id, e);

  let mode: 'todo' | 'task' | null = null;
  let todoWrite: Todo[] = [];
  // TaskCreate / TaskUpdate, by task id; a create whose result has not arrived yet waits under its tool_use_id.
  const tasks = new Map<string, Todo>();
  let seq = 0;

  for (const e of entries) {
    if (e.type !== 'tool_use' || e.parent_tool_use_id) continue;
    const u = e as Use;
    const res = results.get(u.tool_use_id);
    if (res && !res.ok) continue;
    const inp = (u.input ?? {}) as Record<string, unknown>;
    if (isTodoWriteTool(u.name)) {
      if (!Array.isArray(inp.todos)) continue;
      todoWrite = inp.todos.flatMap((t, i): Todo[] => {
        const o = (t ?? {}) as Record<string, unknown>;
        const title = str(o.content) ?? str(o.subject);
        if (!title) return [];
        return [{ key: `w${i}:${title}`, title, active: str(o.activeForm), status: asStatus(o.status) ?? 'pending' }];
      });
      mode = 'todo';
      seq = u.seq;
    } else if (u.name === 'TaskCreate') {
      const title = str(inp.subject) ?? str(inp.content);
      if (!title) continue;
      const id = res ? /^Task #(\S+) created/.exec(res.summary)?.[1] : undefined;
      tasks.set(id ? `t${id}` : `u${u.tool_use_id}`, { key: id ? `t${id}` : `u${u.tool_use_id}`, title, active: str(inp.activeForm), status: 'pending' });
      mode = 'task';
      seq = u.seq;
    } else if (u.name === 'TaskUpdate') {
      const id = str(inp.taskId) ?? (typeof inp.taskId === 'number' ? String(inp.taskId) : undefined);
      const t = id ? tasks.get(`t${id}`) : undefined;
      if (!t) continue;
      if (inp.status === 'deleted') tasks.delete(t.key);
      else {
        t.status = asStatus(inp.status) ?? t.status;
        t.title = str(inp.subject) ?? t.title;
        t.active = str(inp.activeForm) ?? t.active;
      }
      mode = 'task';
      seq = u.seq;
    }
  }
  const items = mode === 'todo' ? todoWrite : mode === 'task' ? [...tasks.values()] : [];
  // Like Claude Code's own list: once every item is completed (or the list is emptied) the list
  // is cleared instead of lingering at "5/5 done".
  if (!items.length || items.every((t) => t.status === 'completed')) return null;
  return { items, done: items.filter((t) => t.status === 'completed').length, seq };
}
