import { describe, expect, it } from 'vitest';
import { hideStreamingStatus, holdVerdicts, inTurn, isOrochiToolLoad, isSetStatusTool, statusCall } from './agentstatus';

describe('agent status', () => {
  it('recognises the tool', () => {
    expect(isSetStatusTool('mcp__orochi__set_status')).toBe(true);
    expect(isSetStatusTool('Bash')).toBe(false);
  });
  it('holds the verdict until its turn is over', () => {
    const kind = (s: string) => (s.startsWith('V') ? 'verdict' : s.startsWith('U') ? 'user' : 'other') as 'verdict' | 'user' | 'other';
    // Mid-turn the trailing verdict stays hidden; once the turn ends it follows the final reply.
    expect(holdVerdicts(['U1', 'V1', 'reply'], kind, true)).toEqual(['U1', 'reply']);
    expect(holdVerdicts(['U1', 'V1', 'reply'], kind, false)).toEqual(['U1', 'reply', 'V1']);
    // The next user message closes the earlier turn, even while the new one runs.
    expect(holdVerdicts(['V1', 'a', 'U2', 'b', 'V2'], kind, true)).toEqual(['a', 'V1', 'U2', 'b']);
    expect(inTurn('running')).toBe(true);
    expect(inTurn('waiting_permission')).toBe(true);
    expect(inTurn('idle')).toBe(false);
    expect(inTurn(null)).toBe(false);
  });
  it('reads a call', () => {
    expect(statusCall({ status: 'done', reason: 'tests pass' })).toEqual({ status: 'done', label: 'Ready for review', reason: 'tests pass' });
    expect(statusCall(null)).toEqual({ status: '', label: '', reason: '' });
  });
  it('hides a status line while it streams in', () => {
    expect(hideStreamingStatus('All done.\norochi-status: done — ok')).toBe('All done.');
    expect(hideStreamingStatus('All done.\n\norochi-st')).toBe('All done.');
    expect(hideStreamingStatus('All done.\n`orochi-status: done`')).toBe('All done.');
    expect(hideStreamingStatus('All done.')).toBe('All done.');
    expect(hideStreamingStatus('Look at\norchestration')).toBe('Look at\norchestration');
    expect(hideStreamingStatus('trailing\n')).toBe('trailing\n');
  });
});

describe('isOrochiToolLoad', () => {
  it('matches ToolSearch selects of orochi tools only', () => {
    expect(isOrochiToolLoad('ToolSearch', { query: 'select:mcp__orochi__set_status' })).toBe(true);
    expect(isOrochiToolLoad('ToolSearch', { query: 'select:mcp__orochi__set_status,mcp__orochi__comment_reply' })).toBe(true);
    expect(isOrochiToolLoad('ToolSearch', { query: 'select:mcp__orochi__set_status,WebFetch' })).toBe(false);
    expect(isOrochiToolLoad('ToolSearch', { query: 'orochi status' })).toBe(false);
    expect(isOrochiToolLoad('Read', { query: 'select:mcp__orochi__set_status' })).toBe(false);
    expect(isOrochiToolLoad('ToolSearch', null)).toBe(false);
  });
});
