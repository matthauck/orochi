import { describe, expect, it } from 'vitest';
import { editPreview, editPreviews, parseUnifiedDiff, shortPath, subDigest, visibleKids } from './editpreview';
import type { TranscriptEntry } from './types';

type ToolUse = Extract<TranscriptEntry, { type: 'tool_use' }>;
type ToolResult = Extract<TranscriptEntry, { type: 'tool_result' }>;

let seq = 0;
const use = (name: string, input: unknown): ToolUse =>
  ({ type: 'tool_use', seq: ++seq, ts: '', tool_use_id: `t${seq}`, name, input, parent_tool_use_id: 'p' }) as unknown as ToolUse;
const res = (id: string, ok: boolean): ToolResult => ({ type: 'tool_result', seq: ++seq, ts: '', tool_use_id: id, ok, summary: '' }) as unknown as ToolResult;

describe('editPreview', () => {
  it('turns an Edit into a hunk', () => {
    const p = editPreview('Edit', { file_path: '/r/a.ts', old_string: 'a\nb', new_string: 'a\nc\nd\n' });
    expect(p).toMatchObject({ file: '/r/a.ts', kind: 'edit', added: 3, removed: 2 });
    expect(p?.hunks).toEqual([{ del: ['a', 'b'], add: ['a', 'c', 'd'] }]);
  });
  it('handles MultiEdit and Write', () => {
    expect(editPreview('MultiEdit', { file_path: '/a', edits: [{ old_string: 'x', new_string: 'y' }, { old_string: '', new_string: 'z' }] })?.hunks).toEqual([
      { del: ['x'], add: ['y'] },
      { del: [], add: ['z'] },
    ]);
    expect(editPreview('Write', { file_path: '/a', content: '1\n2\n' })).toMatchObject({ kind: 'write', added: 2, removed: 0 });
  });
  it('is null for other tools and odd inputs', () => {
    expect(editPreview('Read', { file_path: '/a' })).toBeNull();
    expect(editPreview('Edit', { file_path: '/a' })).toBeNull();
    expect(editPreview('Edit', null)).toBeNull();
  });
});

describe('shortPath', () => {
  it('strips the shared root', () => {
    const all = ['/w/01/src/a.ts', '/w/01/src/lib/b.ts'];
    expect(shortPath(all[0], all)).toBe('a.ts');
    expect(shortPath(all[1], all)).toBe('lib/b.ts');
  });
  it('keeps the tail of a lone path', () => {
    expect(shortPath('/u/me/code/x/src/lib/b.ts', ['/u/me/code/x/src/lib/b.ts'])).toBe('src/lib/b.ts');
  });
});

describe('subDigest', () => {
  it('groups changed files and counts the rest', () => {
    const e1 = use('Edit', { file_path: '/r/src/a.ts', old_string: 'x', new_string: 'y\nz' });
    const e2 = use('Edit', { file_path: '/r/src/a.ts', old_string: 'q', new_string: 'w' });
    const w = use('Write', { file_path: '/r/docs/b.md', content: 'hi' });
    const bad = use('Edit', { file_path: '/r/src/c.ts', old_string: 'x', new_string: 'y' });
    const kids = [use('Read', { file_path: '/r/a' }), use('Read', { file_path: '/r/b' }), e1, use('Grep', { pattern: 'x' }), e2, w, use('Bash', { command: 'ls' }), bad];
    const results = new Map([[bad.tool_use_id, res(bad.tool_use_id, false)]]);
    const d = subDigest(kids, results);
    expect(d.files.map((f) => [f.short, f.edits, f.added, f.removed, f.failed])).toEqual([
      ['src/a.ts', 2, 3, 2, false],
      ['docs/b.md', 1, 1, 0, false],
      ['src/c.ts', 1, 0, 0, true],
    ]);
    expect(d.other).toEqual(['2 reads', '1 search', '1 command']);
  });
});

describe('visibleKids', () => {
  it('shows the last few until expanded', () => {
    const k = Array.from({ length: 10 }, (_, i) => i);
    expect(visibleKids(k, false)).toEqual({ shown: [4, 5, 6, 7, 8, 9], hidden: 4 });
    expect(visibleKids(k, true).hidden).toBe(0);
    expect(visibleKids([1, 2], false)).toEqual({ shown: [1, 2], hidden: 0 });
  });
});

// Shaped like a recorded Codex fileChange item (crates/orochi-harness/tests/fixtures/codex).
const codexInput = {
  file_path: '/w/notes.txt',
  changes: [
    { path: '/w/notes.txt', kind: { type: 'add' }, diff: 'note\nmore\n' },
    { path: '/w/a.rs', kind: { type: 'update', move_path: null }, diff: '@@ -1,3 +1,3 @@\n ctx\n-old\n+new\n ctx\n@@ -9 +9,2 @@\n-x\n+y\n+z\n' },
    { path: '/w/gone.rs', kind: { type: 'delete' }, diff: 'bye\n' },
    { path: '/w/b.rs', kind: { type: 'update', move_path: '/w/c.rs' }, diff: '--- a/b.rs\n+++ b/c.rs\n@@ -1 +1 @@\n-1\n+2\n' },
  ],
};

describe('editPreviews (Codex fileChange)', () => {
  it('makes one preview per changed file', () => {
    const ps = editPreviews('Edit', codexInput);
    expect(ps.map((p) => [p.file, p.kind, p.added, p.removed])).toEqual([
      ['/w/notes.txt', 'add', 2, 0],
      ['/w/a.rs', 'edit', 3, 2],
      ['/w/gone.rs', 'delete', 0, 1],
      ['/w/b.rs', 'edit', 1, 1],
    ]);
    expect(ps[1].hunks).toEqual([
      { del: ['old'], add: ['new'] },
      { del: ['x'], add: ['y', 'z'] },
    ]);
    expect(ps[3].movedTo).toBe('/w/c.rs');
  });
  it('still gives Claude edits one preview, and nothing for other tools', () => {
    expect(editPreviews('Edit', { file_path: '/a', old_string: 'a', new_string: 'b' })).toHaveLength(1);
    expect(editPreviews('Bash', { command: 'ls' })).toEqual([]);
    expect(editPreviews('Edit', { changes: [null, { kind: {} }] })).toEqual([]);
  });
  it('parses a diff without file headers', () => {
    expect(parseUnifiedDiff('-a\n+b\n')).toEqual([{ del: ['a'], add: ['b'] }]);
  });
  it('counts every changed file in a digest', () => {
    const u = use('Edit', codexInput);
    const d = subDigest([u], new Map([[u.tool_use_id, res(u.tool_use_id, true)]]));
    expect(d.files.map((f) => f.path)).toEqual(['/w/notes.txt', '/w/a.rs', '/w/gone.rs', '/w/b.rs']);
    expect(d.other).toEqual([]);
  });
});
