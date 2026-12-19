import { describe, expect, it } from 'vitest';
import {
  COMMENT_HEADER, commentChipLabel, commentsByLine, composeMessage, displayEnd, evaluateComment, isCommentReplyTool,
  lineComments, QUICK_REACTIONS, reanchor, sortForSend, stepTargets, splitCommentRefs, toggleReaction,
} from './comments';
import type { Comment } from './types';

const mk = (over: Partial<Comment> & { path?: string; s?: number; e?: number; side?: 'new' | 'old' } = {}): Comment => {
  const s = over.s ?? 10;
  const e = over.e ?? s;
  return {
    id: over.id ?? 'C1', task_id: 'T', status: 'pending', reply_to: null, author: 'user', created_at: '2026-01-01T00:00:00Z',
    sent_at: null, sent_in_turn: null, outdated: false, lines_changed_since_sent: false,
    current_start_line: s, current_end_line: e, quote: Array.from({ length: e - s + 1 }, (_, i) => `l${s + i}`),
    body: 'b', ...over,
    anchor: { snapshot: 'live', turn: null, path: over.path ?? 'a.rs', start_line: s, end_line: e, side: over.side ?? 'new' },
  };
};

describe('composeMessage (docs/api-m2.md "Message format")', () => {
  it('matches the documented example byte for byte', () => {
    const a = mk({ id: '01JABC', path: 'src/config/loader.rs', s: 14, e: 15, body: '  Return a typed error here instead of unwrap.' });
    a.anchor.snapshot = '3f9a2c1d7e0b4455667788990011223344556677';
    a.anchor.turn = 2;
    const msg = composeMessage(
      [mk({ id: '01JDEF', path: 'src/main.rs', s: 30, side: 'old', body: 'Why was this removed?\n' }), a],
      '  Please also add a test for the malformed-TOML case.  ',
      '9e1d5a7c3b2f00112233445566778899aabbccdd',
    );
    expect(msg).toBe(
      [
        COMMENT_HEADER(2),
        '',
        '[c:01JABC] src/config/loader.rs:14-15 @ 3f9a2c1d7e0b',
        'Return a typed error here instead of unwrap.',
        '',
        '[c:01JDEF] src/main.rs:30 (old side, base 9e1d5a7c3b2f)',
        'Why was this removed?',
        '',
        'Overall:',
        'Please also add a test for the malformed-TOML case.',
      ].join('\n'),
    );
    expect(COMMENT_HEADER(2)).toBe(
      'Review comments on your changes (2):',
    );
  });

  it('live comments, replies, multi-line bodies, missing base; no trailing newline', () => {
    const c = mk({ id: 'C1', s: 10, reply_to: 'P1', body: 'line one\n\n  line three\n' });
    const o = mk({ id: 'C2', path: 'b.rs', s: 3, side: 'old', body: 'x' });
    expect(composeMessage([c, o], '   ')).toBe(
      `${COMMENT_HEADER(2)}\n\n[c:C1] a.rs:10 @ working tree (reply to [c:P1])\nline one\n\n  line three\n\n[c:C2] b.rs:3 (old side)\nx`,
    );
  });

  it('orders by path, start line, created_at, id', () => {
    const cs = [mk({ id: '3', path: 'b.rs', s: 1 }), mk({ id: '2', path: 'a.rs', s: 9 }), mk({ id: '1', path: 'a.rs', s: 2 })];
    expect(sortForSend(cs).map((c) => c.id)).toEqual(['1', '2', '3']);
  });
});

describe('[c:<id>] references', () => {
  it('splits text into plain runs and refs', () => {
    expect(splitCommentRefs('see [c:01J] and [c:02K]!\n[c:03L]')).toEqual([
      { text: 'see ' }, { ref: '01J' }, { text: ' and ' }, { ref: '02K' }, { text: '!\n' }, { ref: '03L' },
    ]);
    expect(splitCommentRefs('the [c:<id>] placeholder and [c: x]')).toEqual([{ text: 'the [c:<id>] placeholder and [c: x]' }]);
    expect(splitCommentRefs('')).toEqual([]);
  });

  it('labels chips with basename and range; unknown is plain "comment"', () => {
    expect(commentChipLabel(mk({ path: 'src/config/loader.rs', s: 14, e: 15 }))).toBe('loader.rs:14-15');
    expect(commentChipLabel(mk({ path: 'main.rs', s: 3 }))).toBe('main.rs:3');
    expect(commentChipLabel(undefined)).toBe('comment');
  });

  it('recognises the tool name with or without the MCP prefix', () => {
    expect(isCommentReplyTool('mcp__orochi__comment_reply')).toBe(true);
    expect(isCommentReplyTool('comment_reply')).toBe(true);
    expect(isCommentReplyTool('Bash')).toBe(false);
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

describe('stepTargets ([ c / ] c)', () => {
  const live = { snapshot: 'live', latest: true };
  const cs = [
    mk({ id: 'b2', path: 'b.rs', s: 5 }),
    mk({ id: 'a9', path: 'a.rs', s: 9 }),
    mk({ id: 'a2', path: 'a.rs', s: 2, status: 'resolved' }),
    mk({ id: 'a2r', path: 'a.rs', s: 3, reply_to: 'a2', status: 'sent' }),
    mk({ id: 'z', path: 'z.rs', s: 1 }),
  ];
  it('orders by file then line, hiding resolved threads (and replies in them)', () => {
    expect(stepTargets(cs, live, ['b.rs', 'a.rs'], false).map((c) => c.id)).toEqual(['b2', 'a9', 'z']);
  });
  it('includes resolved threads when shown', () => {
    expect(stepTargets(cs, live, ['b.rs', 'a.rs'], true).map((c) => c.id)).toEqual(['b2', 'a2', 'a2r', 'a9', 'z']);
  });
  it('drops comments not placeable in a non-latest view', () => {
    expect(stepTargets(cs, { snapshot: 'abc', latest: false }, [], true)).toEqual([]);
  });
});

describe('comments on report items', () => {
  const onItem = (over: Partial<Comment> = {}): Comment => ({
    ...mk({ path: '', s: 1, ...over }), quote: ['Use a "table"'], report_item: 'I9', ...over,
  });

  it('names the item by its [r:] handle and title, first in the message (mirrors orochi-core)', () => {
    const c = onItem({ id: 'C2', body: 'Why not a view?' });
    const r = onItem({ id: 'C3', reply_to: 'C2', body: 'ok', created_at: '2026-01-02T00:00:00Z' });
    const d = mk({ id: 'C1', path: 'a.rs', s: 4 });
    expect(composeMessage([d, r, c])).toBe(
      'Review comments on your changes (3):\n\n' +
        '[c:C2] report item [r:I9] "Use a \\"table\\""\nWhy not a view?\n\n' +
        '[c:C3] report item [r:I9] "Use a \\"table\\"" (reply to [c:C2])\nok\n\n' +
        '[c:C1] a.rs:4 @ working tree\nb',
    );
  });

  it('splits [r:<id>] references out of text next to [c:<id>] ones', () => {
    expect(splitCommentRefs('see [r:01J] and [c:02K]; [x:1] stays')).toEqual([
      { text: 'see ' }, { item: '01J' }, { text: ' and ' }, { ref: '02K' }, { text: '; [x:1] stays' },
    ]);
  });

  it('chips name the item; diff views and comment stepping leave them out', () => {
    expect(commentChipLabel(onItem())).toBe('report: Use a "table"');
    expect(commentChipLabel(onItem({ quote: ['x'.repeat(60)] }))).toBe(`report: ${'x'.repeat(39)}…`);
    const line = mk({ id: 'L' });
    expect(lineComments([onItem(), line])).toEqual([line]);
    expect(stepTargets([onItem({ id: 'R' }), line], { snapshot: 'live', latest: true }, ['a.rs'], true).map((c) => c.id)).toEqual(['L']);
  });

  it('toggles a reaction on and off, keeping order', () => {
    expect(toggleReaction(undefined, '👍')).toEqual(['👍']);
    expect(toggleReaction(['👍', '🎉'], '🚀')).toEqual(['👍', '🎉', '🚀']);
    expect(toggleReaction(['👍', '🎉'], '👍')).toEqual(['🎉']);
    expect(QUICK_REACTIONS).toContain('👍');
  });
});
