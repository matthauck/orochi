// Messages between tasks' agents (`message_task`): shown as their own kind of card, with a link
// to the other task, in both the sender's and the recipient's transcript.

export const MESSAGE_TASK_TOOL = 'mcp__orochi__message_task';
export const isMessageTaskTool = (name: string) => name === MESSAGE_TASK_TOOL;

/**
 * What the sender wrote: a received message's `text` minus the one-line header orochi puts in
 * front for the agent (up to the first `]\n\n`; titles have no newlines).
 */
export function agentMessageBody(text: string): string {
  if (!text.startsWith('[')) return text;
  const i = text.indexOf(']\n\n');
  return i < 0 ? text : text.slice(i + 3);
}

/** Agent messages can be long: past this many lines (or characters), only the start shows until expanded. */
export const AGENT_MESSAGE_LINES = 5;
const AGENT_MESSAGE_CHARS = 500;
export const isLongAgentMessage = (body: string) =>
  body.trim().split('\n').length > AGENT_MESSAGE_LINES || body.length > AGENT_MESSAGE_CHARS;

/** The `message_task` call's input: the task named (an id, `parent` or a session name) and the message. */
export function messageTaskInput(input: unknown): { to: string; message: string } {
  const o = input && typeof input === 'object' ? (input as Record<string, unknown>) : {};
  return {
    to: typeof o.task_id === 'string' ? o.task_id.trim() : '',
    message: typeof o.message === 'string' ? o.message : '',
  };
}

/**
 * The id of the task a successful call reached, read from its result text
 * (`Delivered to task "<title>" (task <id>). …`). The call's own `task_id` may be `parent` or a
 * session name, so this is the reliable one.
 */
export function messageTaskTarget(summary: string | undefined): string | null {
  // The last one: a title could contain the pattern too, and it comes first.
  const all = summary ? [...summary.matchAll(/\(task ([0-9A-Za-z]+)\)\./g)] : [];
  return all.length ? all[all.length - 1][1] : null;
}
