import { describe, expect, it } from 'vitest';
import { isSetStatusTool, statusCall, statusChip } from './agentstatus';

describe('agent status', () => {
  it('recognises the old set_status tool', () => {
    expect(isSetStatusTool('mcp__orochi__set_status')).toBe(true);
    expect(isSetStatusTool('Bash')).toBe(false);
  });

  it('labels a status and passes unknown ones through', () => {
    expect(statusChip('needs_input', 'go-ahead?')).toEqual({ status: 'needs_input', label: 'Waiting for you', reason: 'go-ahead?' });
    expect(statusChip('done', undefined)).toEqual({ status: 'done', label: 'Ready for review', reason: '' });
    expect(statusChip('idle', 'answered')).toEqual({ status: 'idle', label: 'Idle', reason: 'answered' });
    expect(statusChip('maybe', 'x').label).toBe('maybe');
  });

  it('reads a set_status call', () => {
    expect(statusCall({ status: 'done', reason: 'tests pass' })).toEqual({ status: 'done', label: 'Ready for review', reason: 'tests pass' });
    expect(statusCall(null)).toEqual({ status: '', label: '', reason: '' });
  });
});
