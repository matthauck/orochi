// Tiny client cache: bounded LRU + in-flight request dedupe, for stale-while-revalidate views.
// Pattern: `peek(key)` renders instantly from cache, `load(key, loader)` revalidates in the background.

/** Insertion-ordered LRU map: `get`/`set` mark the key most recent, the oldest entries drop past `max`. */
export class Lru<V> {
  private m = new Map<string, V>();
  constructor(readonly max: number, private onEvict?: (key: string, v: V) => void) {}

  get size() { return this.m.size; }
  has(k: string) { return this.m.has(k); }
  /** Read without changing recency. */
  peek(k: string): V | undefined { return this.m.get(k); }
  get(k: string): V | undefined {
    const v = this.m.get(k);
    if (v !== undefined) {
      this.m.delete(k);
      this.m.set(k, v);
    }
    return v;
  }
  set(k: string, v: V) {
    this.m.delete(k);
    this.m.set(k, v);
    while (this.m.size > this.max) {
      const oldest = this.m.keys().next().value as string;
      const ev = this.m.get(oldest) as V;
      this.m.delete(oldest);
      this.onEvict?.(oldest, ev);
    }
  }
  delete(k: string) { this.m.delete(k); }
  clear() { this.m.clear(); }
  keys(): string[] { return [...this.m.keys()]; }
}

export interface Swr<V> {
  /** Cached value (marks it recently used), or undefined. */
  peek(key: string): V | undefined;
  /** Fetch with `loader`, store the result, and share one request among concurrent callers of the same key. */
  load(key: string, loader: () => Promise<V>, opts?: { fresh?: boolean }): Promise<V>;
  /** Drop entries whose key starts with `prefix` (e.g. one task's views). */
  invalidate(prefix: string): void;
  readonly size: number;
}

export function createSwr<V>(max: number): Swr<V> {
  const cache = new Lru<V>(max);
  const inflight = new Map<string, Promise<V>>();
  return {
    peek: (k) => cache.get(k),
    load(key, loader, opts) {
      // `fresh`: the data is known to have changed, so an already running request may be stale: start another.
      const running = opts?.fresh ? undefined : inflight.get(key);
      if (running) return running;
      const p: Promise<V> = loader()
        .then((v) => {
          // A fresher request for the same key may have been started meanwhile; only the latest one writes.
          if (inflight.get(key) === p) cache.set(key, v);
          return v;
        })
        .finally(() => {
          if (inflight.get(key) === p) inflight.delete(key);
        });
      inflight.set(key, p);
      return p;
    },
    invalidate(prefix) {
      for (const k of cache.keys()) if (k.startsWith(prefix)) cache.delete(k);
    },
    get size() { return cache.size; },
  };
}

/** Run `fn` once the pointer/cursor has rested on `key` for `ms` (cancelled if the key changes first). */
export function debounceByKey(ms: number) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let last: string | null = null;
  return (key: string | null, fn: () => void) => {
    if (key === last) return;
    last = key;
    clearTimeout(timer);
    if (key !== null) timer = setTimeout(fn, ms);
  };
}
