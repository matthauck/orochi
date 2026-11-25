import { describe, expect, it } from 'vitest';
import { applySuggestion, suggestData, suggestFilter, type SuggestData } from './filtersuggest';
import type { PrView } from './types';

const data: SuggestData = { hosts: ['github.com', 'ghe.corp.example'], repos: ['acme/webapp', 'mhauck/orochi'], authors: ['alice', 'bob'], labels: ['bug', 'work'] };
const at = (s: string, caret = s.length) => suggestFilter(s, caret, data);

describe('suggestFilter', () => {
  it('is quiet for an empty word', () => {
    expect(at('')).toBeNull();
    expect(at('is:failing ')).toBeNull();
  });
  it('completes qualifier keys', () => {
    expect(at('re')!.items.map((i) => i.label)).toContain('repo:');
    expect(at('h')!.items.map((i) => i.label)).toEqual(['host:']);
    expect(at('-i')!.items[0].insert).toBe('-is:');
  });
  it('gives nothing for plain text', () => {
    expect(at('fix')).toBeNull();
    expect(at('zzz:')).toBeNull();
  });
  it('lists is: values and narrows them', () => {
    expect(at('is:')!.items.length).toBeGreaterThan(5);
    const s = at('is:fa')!;
    expect(s.items[0].label).toBe('failing');
    expect(s.items[0].insert).toBe('is:failing ');
  });
  it('offers the PR state and watch values', () => {
    expect(at('is:mer')!.items[0]).toMatchObject({ label: 'merged', insert: 'is:merged ', hint: 'merged PRs' });
    expect(at('-is:clo')!.items[0].insert).toBe('-is:closed ');
    expect(at('is:watch')!.items[0].label).toBe('watched');
  });
  it('keeps negation on values', () => {
    expect(at('-is:dr')!.items[0].insert).toBe('-is:draft ');
  });
  it('suggests hosts, repos and authors from the data', () => {
    expect(at('host:')!.items.map((i) => i.label)).toEqual(['github.com', 'ghe.corp.example']);
    expect(at('repo:orc')!.items[0].label).toBe('mhauck/orochi');
    expect(at('author:@al')!.items[0].label).toBe('alice');
    expect(at('label:b')!.items[0].label).toBe('bug');
    expect(at('role:')!.items.map((i) => i.label)).toContain('reviewer');
  });
  it('stops once the value is fully typed', () => {
    expect(at('author:alice')).toBeNull();
  });
  it('works on the word at the caret, not the end', () => {
    const raw = 'is:fa foo';
    const s = suggestFilter(raw, 5, data)!;
    expect([s.from, s.to]).toEqual([0, 5]);
    expect(applySuggestion(raw, s, s.items[0])).toEqual({ text: 'is:failing  foo', caret: 11 });
  });
  it('applies to the last word only', () => {
    const s = at('author:bob is:ap')!;
    expect(applySuggestion('author:bob is:ap', s, s.items[0]).text).toBe('author:bob is:approved ');
  });
});

describe('suggestFilter key restriction', () => {
  it('only offers the allowed keys', () => {
    const d = { ...data, keys: ['host'] };
    expect(suggestFilter('h', 1, d)!.items.map((i) => i.label)).toEqual(['host:']);
    expect(suggestFilter('re', 2, d)).toBeNull();
    expect(suggestFilter('is:', 3, d)).toBeNull();
  });
  it('offers the Tasks list its own is: values', () => {
    const d = { ...data, keys: ['host', 'is'], isValues: ['archived', 'archive', 'mine', 'others'] };
    expect(suggestFilter('is:arch', 7, d)!.items.map((i) => i.label).sort()).toEqual(['archive', 'archived']);
    expect(suggestFilter('-is:ot', 6, d)!.items[0].insert).toBe('-is:others ');
    expect(suggestFilter('is:fail', 7, d)).toBeNull();
  });
});

describe('suggestData', () => {
  it('collects distinct hosts, repos, authors (most active first) and labels', () => {
    const pr = (owner: string, repo: string, author: string, labels: string[]) =>
      ({ owner, repo, author, html_url: `https://github.com/${owner}/${repo}/pull/1`, forge: 'github', signals: { labels } }) as unknown as PrView;
    const d = suggestData(
      { a: pr('Acme', 'web', 'Bob', ['Bug']), b: pr('acme', 'web', 'alice', []), c: pr('acme', 'api', 'bob', []) },
      [],
      ['GHE.corp'],
    );
    expect(d.hosts).toEqual(['ghe.corp', 'github.com']);
    expect(d.repos).toEqual(['acme/api', 'acme/web']);
    expect(d.authors).toEqual(['bob', 'alice']);
    expect(d.labels).toEqual(['bug']);
  });
});
