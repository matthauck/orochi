import { describe, expect, it } from 'vitest';
import { applyEvent, emptyState, type State } from './reduce';

// Regression: the reducer must mutate through the reactive proxy ($state), not a detached raw object.
describe('applyEvent on a $state proxy', () => {
  it('appends and replaces transcript entries visibly', () => {
    const s = $state({ ...emptyState(), transcripts: { T: [] } } as State);
    const e = (seq: number, text: string) =>
      ({ seq, task_id: 'T', session_id: null, ts: '', type: 'assistant_text', message_id: 'm', text, partial: true }) as never;
    applyEvent(s, { type: 'transcript_appended', entry: e(1, 'a') });
    applyEvent(s, { type: 'transcript_appended', entry: e(1, 'ab') });
    applyEvent(s, { type: 'transcript_appended', entry: e(2, 'c') });
    expect(s.transcripts.T).toHaveLength(2);
    expect((s.transcripts.T[0] as { text: string }).text).toBe('ab');
  });
  it('records turns visibly', () => {
    const s = $state({ ...emptyState(), transcripts: { T: [] } } as State);
    applyEvent(s, { type: 'turn_snapshotted', task_id: 'T', turn: { n: 1 } as never });
    expect(s.turns.T).toHaveLength(1);
  });
  it('applies comment events visibly', () => {
    const s = $state({ ...emptyState(), transcripts: { T: [] } } as State);
    applyEvent(s, { type: 'comment_created', comment: { id: 'C', task_id: 'T', created_at: '1' } as never });
    expect(s.comments.T).toHaveLength(1);
  });
  it('applies pr_updated and forge_status visibly', () => {
    const s = $state({ ...emptyState(), transcripts: { T: [] } } as State);
    applyEvent(s, { type: 'pr_updated', pr: { forge: 'g', owner: 'o', repo: 'r', number: 1 } as never });
    applyEvent(s, { type: 'forge_status', status: { id: 'g' } as never });
    expect(Object.keys(s.prs)).toEqual(['g/o/r#1']);
    expect(s.forge).toHaveLength(1);
  });
});

describe('M4 events on a $state proxy', () => {
  it('records firings visibly', () => {
    const s = $state(emptyState());
    applyEvent(s, { type: 'rule_fired', firing: { id: 1 } as never });
    expect(s.firings).toHaveLength(1);
  });
});
