import { describe, expect, it } from 'vitest';
import {
  commentsByLine, composeMessage, displayEnd, evaluateComment, fenceFor, reanchor, sortForSend,
} from './comments';
import type { Comment } from './types';

const mk = (over: Partial<Comment> & { path?: string; s?: number; e?: number; side?: 'new' | 'old' } = {}): Comment => {
  const s = over.s ?? 10;
  const e = over.e ?? s;
  return {
    id: over.id ?? 'C1', task_id: 'T', status: 'pending', reply_to: null, created_at: '2026-01-01T00:00:00Z',
    sent_at: null, sent_in_turn: null, outdated: false, lines_changed_since_sent: false,
    current_start_line: s, current_end_line: e, quote: Array.from({ length: e - s + 1 }, (_, i) => `l${s + i}`),
    body: 'b', ...over,
    anchor: { snapshot: 'live', turn: null, path: over.path ?? 'a.rs', start_line: s, end_line: e, side: over.side ?? 'new' },
  };
};

describe('composeMessage (docs/api-m2.md "Message format")', () => {
  it('matches the documented example byte for byte', () => {
    const msg = composeMessage(
      [
        { ...mk({ id: 'B', path: 'src/main.rs', s: 30, side: 'old' }), quote: ['let c = load();'], body: 'Why was this removed?\n' },
        { ...mk({ id: 'A', path: 'src/config/loader.rs', s: 14, e: 15 }), quote: ['let s = read()?;', 'let c = parse(&s).unwrap();'], body: '  Return a typed error here instead of unwrap.' },
      ],
      '  Please also add a test for the malformed-TOML case.  ',
    );
    expect(msg).toBe(
      [
        'Review comments on your changes (2):',
        '',
        '## 1. src/config/loader.rs:14-15',
        '```',
        'let s = read()?;',
        'let c = parse(&s).unwrap();',
        '```',
        'Return a typed error here instead of unwrap.',
        '',
        '## 2. src/main.rs:30 (old)',
        '```',
        'let c = load();',
        '```',
        'Why was this removed?',
        '',
        '## Overall',
        'Please also add a test for the malformed-TOML case.',
      ].join('\n'),
    );
  });

  it('omits Overall for a blank note and has no trailing newline', () => {
    const m = composeMessage([mk()], '   ');
    expect(m).toBe('Review comments on your changes (1):\n\n## 1. a.rs:10\n```\nl10\n```\nb');
  });

  it('uses a longer fence when the quote contains backticks', () => {
    expect(fenceFor(['x', 'a ``` b'])).toBe('````');
    expect(fenceFor(['plain'])).toBe('```');
    const c = { ...mk(), quote: ['```rust'] };
    expect(composeMessage([c])).toContain('````\n```rust\n````');
  });

  it('orders by path, start line, created_at, id', () => {
    const cs = [mk({ id: '3', path: 'b.rs', s: 1 }), mk({ id: '2', path: 'a.rs', s: 9 }), mk({ id: '1', path: 'a.rs', s: 2 })];
    expect(sortForSend(cs).map((c) => c.id)).toEqual(['1', '2', '3']);
  });
});

describe('reanchor', () => {
  const file = ['a', 'b', 'c', 'b', 'c', 'd'];
  it('finds the quote where it is', () => expect(reanchor(['b', 'c'], file, 2)).toEqual({ start: 2, end: 3 }));
  it('picks the nearest occurrence, earlier on ties', () => {
    expect(reanchor(['b', 'c'], file, 4)).toEqual({ start: 4, end: 5 });
    expect(reanchor(['b', 'c'], file, 3)).toEqual({ start: 2, end: 3 });
  });
  it('follows shifted lines and ignores trailing whitespace', () => {
    expect(reanchor(['x  ', 'y'], ['new', 'new2', 'x', 'y  '], 1)).toEqual({ start: 3, end: 4 });
  });
  it('returns null when the quote is gone or empty', () => {
    expect(reanchor(['zzz'], file, 1)).toBeNull();
    expect(reanchor([], file, 1)).toBeNull();
    expect(reanchor(['a', 'b', 'c', 'b', 'c', 'd', 'e'], file, 1)).toBeNull();
  });
});

describe('evaluateComment', () => {
  const sent = { ...mk({ s: 2, e: 3 }), quote: ['b', 'c'], status: 'sent' as const, sent_in_turn: 2 };
  it('unchanged', () => {
    expect(evaluateComment(sent, 'a\nb\nc\nd', 2)).toEqual({ outdated: false, lines_changed_since_sent: false, current_start_line: 2, current_end_line: 3 });
  });
  it('moved but intact: not changed, new position', () => {
    expect(evaluateComment(sent, 'x\na\nb\nc\nd', 2)).toMatchObject({ lines_changed_since_sent: false, outdated: false, current_start_line: 3, current_end_line: 4 });
  });
  it('edited: changed and gone', () => {
    expect(evaluateComment(sent, 'a\nb\nCHANGED\nd', 2)).toMatchObject({ lines_changed_since_sent: true, outdated: true, current_start_line: null });
  });
  it('is not evaluated before the sent turn or for pending / old-side comments', () => {
    expect(evaluateComment(sent, 'a\nCHANGED', 1).lines_changed_since_sent).toBe(false);
    expect(evaluateComment({ ...sent, status: 'pending', sent_in_turn: null }, 'a\nx', 5).lines_changed_since_sent).toBe(false);
    expect(evaluateComment({ ...sent, anchor: { ...sent.anchor, side: 'old' } }, 'zz', 5)).toMatchObject({ outdated: false, lines_changed_since_sent: false, current_start_line: 2 });
  });
  it('missing file counts as gone', () => {
    expect(evaluateComment(sent, undefined, 2)).toMatchObject({ outdated: true, lines_changed_since_sent: true });
  });
});

describe('placement', () => {
  it('latest view uses re-anchored lines; historical views only their own snapshot', () => {
    const c = { ...mk({ s: 5 }), anchor: { snapshot: 'abc', turn: 2, path: 'a.rs', start_line: 5, end_line: 5, side: 'new' as const }, current_start_line: 8, current_end_line: 8 };
    expect(displayEnd(c, { snapshot: 'live', latest: true })).toBe(8);
    expect(displayEnd(c, { snapshot: 'abc', latest: false })).toBe(5);
    expect(displayEnd(c, { snapshot: 'other', latest: false })).toBeNull();
    expect(displayEnd({ ...c, current_end_line: null, outdated: true }, { snapshot: 'live', latest: true })).toBe(5);
    expect([...commentsByLine([c], { snapshot: 'live', latest: true }).keys()]).toEqual(['a.rs:new:8']);
  });
});
