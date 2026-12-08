import { describe, expect, it } from 'vitest';
import { agentMessageBody, isLongAgentMessage, isMessageTaskTool, messageTaskInput, messageTaskTarget } from './agentmsg';

describe('agent messages', () => {
  it('drops the header orochi wrote for the agent', () => {
    const text = '[from task "mid" (01ABC), another orochi agent, not the user. Reply with message_task and task_id `01ABC` if it asks you something.]\n\nthe API is ready\n\nsee [docs]';
    expect(agentMessageBody(text)).toBe('the API is ready\n\nsee [docs]');
    expect(agentMessageBody('no header')).toBe('no header');
    expect(agentMessageBody('[unterminated')).toBe('[unterminated');
  });
  it('collapses long messages', () => {
    expect(isLongAgentMessage('short\nnote')).toBe(false);
    expect(isLongAgentMessage('a\nb\nc\nd\ne\nf')).toBe(true);
    expect(isLongAgentMessage('x'.repeat(501))).toBe(true);
  });
  it('reads the call and the task it reached', () => {
    expect(isMessageTaskTool('mcp__orochi__message_task')).toBe(true);
    expect(isMessageTaskTool('SendMessage')).toBe(false);
    expect(messageTaskInput({ task_id: ' parent ', message: 'hi' })).toEqual({ to: 'parent', message: 'hi' });
    expect(messageTaskInput(null)).toEqual({ to: '', message: '' });
    expect(messageTaskTarget('Delivered to task "a (b)" (task 01JXYZ). Its answer…')).toBe('01JXYZ');
    expect(messageTaskTarget('message not sent: 404')).toBeNull();
    expect(messageTaskTarget(undefined)).toBeNull();
  });
});
