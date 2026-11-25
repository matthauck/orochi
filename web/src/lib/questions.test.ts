import { describe, expect, it } from 'vitest';
import { answerText, buildAnswers, emptyPick, givenAnswers, parseQuestions, setOther, toggleOther, togglePick, type Pick } from './questions';

const input = {
  questions: [
    { question: 'Which target?', header: 'Target', multiSelect: false, options: [{ label: 'PR', description: 'a PR' }, { label: 'Branch', description: '' }] },
    { question: 'Which checks?', header: 'Checks', multiSelect: true, options: [{ label: 'Tests' }, { label: 'Lint' }] },
    { header: 'broken' },
  ],
};

describe('questions', () => {
  it('parses questions and skips malformed ones', () => {
    const qs = parseQuestions(input);
    expect(qs.map((q) => q.question)).toEqual(['Which target?', 'Which checks?']);
    expect(qs[1].multiSelect).toBe(true);
    expect(qs[1].options[0]).toEqual({ label: 'Tests', description: '' });
    expect(parseQuestions(null)).toEqual([]);
    expect(parseQuestions({ questions: 'x' })).toEqual([]);
  });

  it('single select replaces, and Other is one more choice', () => {
    const [single, multi] = parseQuestions(input);
    let p: Pick = emptyPick();
    p = togglePick(single, p, 'PR');
    p = togglePick(single, p, 'Branch');
    expect(p.labels).toEqual(['Branch']);
    // Typing chooses Other instead of the option.
    p = setOther(single, p, 'PR 42');
    expect(p).toEqual({ labels: [], other: 'PR 42', otherOn: true });
    expect(answerText(single, p)).toBe('PR 42');
    // Picking an option leaves Other but keeps its text for later.
    p = togglePick(single, p, 'PR');
    expect(p).toEqual({ labels: ['PR'], other: 'PR 42', otherOn: false });
    expect(answerText(single, p)).toBe('PR');
    p = toggleOther(single, p);
    expect(answerText(single, p)).toBe('PR 42');
    expect(answerText(single, toggleOther(single, p))).toBe('');
    // Clearing the text keeps the choice (an empty Other is no answer yet).
    expect(setOther(single, p, '')).toEqual({ labels: [], other: '', otherOn: true });

    let m: Pick = emptyPick();
    m = togglePick(multi, m, 'Lint');
    m = togglePick(multi, m, 'Tests');
    m = setOther(multi, m, 'types');
    expect(answerText(multi, m)).toBe('Tests, Lint, types');
    m = togglePick(multi, m, 'Lint');
    expect(answerText(multi, m)).toBe('Tests, types');
    m = toggleOther(multi, m);
    expect(answerText(multi, m)).toBe('Tests');
  });

  it('builds answers only when every question is answered', () => {
    const qs = parseQuestions(input);
    const picks: Pick[] = [{ labels: ['PR'], other: '', otherOn: false }, { labels: [], other: '  ', otherOn: true }];
    expect(buildAnswers(qs, picks)).toBeNull();
    picks[1] = { labels: ['Tests'], other: '', otherOn: false };
    expect(buildAnswers(qs, picks)).toEqual({ 'Which target?': 'PR', 'Which checks?': 'Tests' });
    expect(buildAnswers([], [])).toBeNull();
  });

  it('reads given answers', () => {
    expect(givenAnswers({ ...input, answers: { 'Which target?': 'PR', bad: 1 } })).toEqual({ 'Which target?': 'PR' });
    expect(givenAnswers(input)).toEqual({});
  });
});
