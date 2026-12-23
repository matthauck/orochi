import { describe, expect, it } from 'vitest';
import { buildsChip } from './buildgate';
import type { BuildInfo, BuildsStatus } from './types';

const GB = 2 ** 30;
const b = (id: number, state: BuildInfo['state'], task?: string): BuildInfo => ({
  id,
  task_id: task,
  tool: 'cargo',
  command: 'cargo build',
  state,
  memory_bytes: 0,
  estimate_bytes: 3 * GB,
  queued_at: '2026-12-16T00:00:00Z',
});
const status = (builds: BuildInfo[]): BuildsStatus => ({ enabled: true, builds, total_memory_bytes: 16 * GB, available_memory_bytes: 2 * GB, pressure: 'warn' });
const title = (id: string) => (id === 't1' ? 'Fix the parser' : undefined);

describe('buildsChip', () => {
  it('is hidden while builds just run', () => {
    expect(buildsChip(null, title)).toBeNull();
    expect(buildsChip(status([b(1, 'running', 't1')]), title)).toBeNull();
  });

  it('counts waiting and paused builds and names their tasks', () => {
    const c = buildsChip(status([b(1, 'running'), b(2, 'queued', 't1'), b(3, 'paused', 't2')]), title)!;
    expect(c.text).toBe('Builds: 1 waiting for memory, 1 paused');
    expect(c.tone).toBe('error');
    expect(c.task).toBe('t2');
    expect(c.tip).toContain('2.0 GB of 16.0 GB free, pressure warn.');
    expect(c.tip).toContain('waiting: cargo build (Fix the parser), needs ~3.0 GB');
  });

  it('says how much of the free memory is spoken for', () => {
    const s = status([b(2, 'queued', 't1')]);
    expect(buildsChip(s, title)!.tip).not.toContain('Of that');
    const c = buildsChip({ ...s, reserved_memory_bytes: 1.5 * GB, keep_free_memory_bytes: 2.4 * GB }, title)!;
    expect(c.tip).toContain('Of that, 1.5 GB reserved for running builds and 2.4 GB always kept free.');
  });

  it('warns when builds only wait', () => {
    const c = buildsChip(status([b(2, 'queued', 't1')]), title)!;
    expect(c.tone).toBe('warn');
    expect(c.task).toBe('t1');
  });
});
