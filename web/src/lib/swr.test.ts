import { describe, expect, it } from 'vitest';
import { createSwr, Lru } from './swr';

describe('Lru', () => {
  it('evicts the least recently used entry past max', () => {
    const evicted: string[] = [];
    const l = new Lru<number>(2, (k) => evicted.push(k));
    l.set('a', 1);
    l.set('b', 2);
    l.get('a');
    l.set('c', 3);
    expect(l.keys()).toEqual(['a', 'c']);
    expect(evicted).toEqual(['b']);
  });
  it('peek does not change recency', () => {
    const l = new Lru<number>(2);
    l.set('a', 1);
    l.set('b', 2);
    l.peek('a');
    l.set('c', 3);
    expect(l.has('a')).toBe(false);
  });
});

describe('createSwr', () => {
  it('shares one in-flight request per key and caches the result', async () => {
    const s = createSwr<number>(3);
    let calls = 0;
    const loader = async () => ++calls;
    const [a, b] = await Promise.all([s.load('k', loader), s.load('k', loader)]);
    expect([a, b, calls]).toEqual([1, 1, 1]);
    expect(s.peek('k')).toBe(1);
    expect(await s.load('k', loader)).toBe(2); // revalidation fetches again
    expect(s.peek('k')).toBe(2);
  });
  it('does not cache failures and lets the next call retry', async () => {
    const s = createSwr<number>(3);
    await expect(s.load('k', () => Promise.reject(new Error('x')))).rejects.toThrow('x');
    expect(s.peek('k')).toBeUndefined();
    expect(await s.load('k', async () => 7)).toBe(7);
  });
  it('invalidates by prefix', async () => {
    const s = createSwr<number>(5);
    await s.load('T1|a', async () => 1);
    await s.load('T2|a', async () => 2);
    s.invalidate('T1|');
    expect(s.peek('T1|a')).toBeUndefined();
    expect(s.peek('T2|a')).toBe(2);
  });
});
