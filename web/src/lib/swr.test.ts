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

  /** A loader that settles only when told to, or rejects when its signal aborts (like `fetch`). */
  const pending = () => {
    const seen: AbortSignal[] = [];
    let resolve: (v: number) => void = () => {};
    const loader = (sig: AbortSignal) =>
      new Promise<number>((res, rej) => {
        seen.push(sig);
        resolve = res;
        sig.addEventListener('abort', () => rej(new Error('aborted')));
      });
    return { seen, loader, resolve: (v: number) => resolve(v) };
  };

  it('aborts the request when its only caller cancels, and the next load starts afresh', async () => {
    const s = createSwr<number>(3);
    const l = pending();
    const ctl = new AbortController();
    const p = s.load('k', l.loader, { signal: ctl.signal });
    ctl.abort();
    await expect(p).rejects.toThrow('aborted');
    expect(l.seen[0].aborted).toBe(true);
    // Not joined to the aborted request.
    expect(await s.load('k', async () => 5)).toBe(5);
    expect(s.peek('k')).toBe(5);
  });

  it('keeps a shared request going while another caller still holds it', async () => {
    const s = createSwr<number>(3);
    const l = pending();
    const a = new AbortController();
    const b = new AbortController();
    const pa = s.load('k', l.loader, { signal: a.signal });
    const pb = s.load('k', l.loader, { signal: b.signal });
    expect(pb).toBe(pa);
    a.abort();
    expect(l.seen[0].aborted).toBe(false);
    l.resolve(3);
    expect(await pb).toBe(3);
    expect(s.peek('k')).toBe(3);
  });

  it('aborts a shared request once every signalled caller cancels', async () => {
    const s = createSwr<number>(3);
    const l = pending();
    const a = new AbortController();
    const b = new AbortController();
    const p = s.load('k', l.loader, { signal: a.signal });
    void s.load('k', l.loader, { signal: b.signal });
    a.abort();
    b.abort();
    await expect(p).rejects.toThrow('aborted');
    expect(l.seen).toHaveLength(1);
    expect(l.seen[0].aborted).toBe(true);
  });
});
