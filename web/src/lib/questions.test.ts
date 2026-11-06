import { describe, expect, it } from 'vitest';
import { answerText, buildAnswers, givenAnswers, parseQuestions, setOther, togglePick, type Pick } from './questions';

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

  it('single select replaces, multi select toggles, other mixes in', () => {
    const [single, multi] = parseQuestions(input);
    let p: Pick = { labels: [], other: '' };
    p = togglePick(single, p, 'PR');
    p = togglePick(single, p, 'Branch');
    expect(p.labels).toEqual(['Branch']);
    p = setOther(single, p, 'PR 42');
    expect(answerText(single, p)).toBe('Branch, PR 42');
    p = togglePick(single, p, 'PR');
    expect(p).toEqual({ labels: ['PR'], other: 'PR 42' });
    expect(answerText(single, togglePick(single, p, 'PR'))).toBe('PR 42');

    let m: Pick = { labels: [], other: '' };
    m = togglePick(multi, m, 'Lint');
    m = togglePick(multi, m, 'Tests');
    m = setOther(multi, m, 'types');
    expect(answerText(multi, m)).toBe('Tests, Lint, types');
    m = togglePick(multi, m, 'Lint');
    expect(answerText(multi, m)).toBe('Tests, types');
  });

  it('builds answers only when every question is answered', () => {
    const qs = parseQuestions(input);
    const picks: Pick[] = [{ labels: ['PR'], other: '' }, { labels: [], other: '  ' }];
    expect(buildAnswers(qs, picks)).toBeNull();
    picks[1] = { labels: ['Tests'], other: '' };
    expect(buildAnswers(qs, picks)).toEqual({ 'Which target?': 'PR', 'Which checks?': 'Tests' });
    expect(buildAnswers([], [])).toBeNull();
  });

  it('reads given answers', () => {
    expect(givenAnswers({ ...input, answers: { 'Which target?': 'PR', bad: 1 } })).toEqual({ 'Which target?': 'PR' });
    expect(givenAnswers(input)).toEqual({});
  });
});
