import { describe, expect, it } from 'vitest';
import { drainText, noticeLabel } from './drain';
import { applyEvent, emptyState } from './reduce';

describe('drain', () => {
  it('words the chip', () => {
    expect(drainText({ running: 0 })).toBe('Restart pending');
    expect(drainText({ running: 1 })).toBe('Restart pending: waiting on 1 subagent / background job');
    expect(drainText({ running: 3 })).toBe('Restart pending: waiting on 3 subagents / background jobs');
  });
  it('drain_status events replace the state', () => {
    const s = emptyState();
    expect(s.drain).toBeNull();
    applyEvent(s, { type: 'drain_status', status: { draining: true, since: '2026-01-01T00:00:00Z', running: 2 } });
    expect(s.drain?.running).toBe(2);
    applyEvent(s, { type: 'drain_status', status: { draining: false, since: null, running: 0 } });
    expect(s.drain?.draining).toBe(false);
  });
});

describe('noticeLabel', () => {
  it('labels known notices and falls back for new ones', () => {
    expect(noticeLabel('restart_pending')).toBe('Restart pending: asked the agent to wrap up');
    expect(noticeLabel('restarted')).toBe('orochi restarted: asked the agent to continue');
    expect(noticeLabel('something_new')).toBe('Message from orochi');
  });
});
