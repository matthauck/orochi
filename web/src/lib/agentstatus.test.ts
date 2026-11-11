import { describe, expect, it } from 'vitest';
import { hideStreamingStatus, isOrochiToolLoad, isSetStatusTool, statusCall } from './agentstatus';

describe('agent status', () => {
  it('recognises the tool', () => {
    expect(isSetStatusTool('mcp__orochi__set_status')).toBe(true);
    expect(isSetStatusTool('Bash')).toBe(false);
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
