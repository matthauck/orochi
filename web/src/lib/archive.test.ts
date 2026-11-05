import { describe, expect, it } from 'vitest';
import { archiveCandidates, deleteSummaryLines, notDoneReason } from './archive';
import type { TaskDeleteSummary, TaskView } from './types';

const t = (id: string, over: Partial<TaskView> = {}) => ({ id, repo_id: 'R1', done_at: null, archived_at: null, ...over }) as TaskView;

describe('archive helpers', () => {
  it('explains that active tasks must be marked done first', () => {
    expect(notDoneReason(t('a'), 'archive')).toMatch(/mark it done first/);
    expect(notDoneReason(t('a', { done_at: 'x' }), 'delete')).toBeNull();
    expect(notDoneReason(null, 'archive')).toBeTruthy();
  });

  it('archiveCandidates: done and not archived, optionally per repo', () => {
    const tasks = {
      a: t('a'),
      b: t('b', { done_at: 'x' }),
      c: t('c', { done_at: 'x', archived_at: 'y' }),
      d: t('d', { done_at: 'x', repo_id: 'R2' }),
    };
    expect(archiveCandidates(tasks).map((x) => x.id).sort()).toEqual(['b', 'd']);
    expect(archiveCandidates(tasks, 'R2').map((x) => x.id)).toEqual(['d']);
  });

  it('deleteSummaryLines separates removed and kept, naming why a branch is kept', () => {
    const s: TaskDeleteSummary = {
      task_id: 'T', title: 'x', dry_run: true, sessions: 1, turns: 2, transcript_entries: 10, comments: 0, permissions: 1,
      drafts_removed: 1, drafts_kept: 2, snapshot_refs: 2,
      branch: { name: 'me/x', action: 'kept', reason: 'has unpushed commits' }, audit_kept: true,
    };
    const l = deleteSummaryLines(s);
    expect(l.remove).toContain('1 session');
    expect(l.remove).toContain('10 transcript entries');
    expect(l.remove).toContain('1 pending or discarded draft');
    expect(l.keep[0]).toBe('Kept branch me/x (has unpushed commits)');
    expect(l.keep).toContain('2 approved drafts (history)');
    expect(l.remove.some((r) => r.startsWith('local branch'))).toBe(false);
    const d = deleteSummaryLines({ ...s, branch: { name: 'me/x', action: 'deleted', reason: 'merged into origin/main' } });
    expect(d.remove).toContain('local branch me/x (merged into origin/main)');
    expect(d.keep.some((k) => k.startsWith('Kept branch'))).toBe(false);
  });
});
