// One in-flight request per key, shared by concurrent callers. An entry older than `maxAgeMs` is
// treated as lost (a request that hung, e.g. while the daemon was busy starting a session) so the
// next caller starts a fresh one instead of waiting on it forever.

export interface Inflight {
  /** Run `start` unless a younger-than-`maxAgeMs` request for `key` is already running; share its promise. */
  run<T>(key: string, start: () => Promise<T>): Promise<T>;
}

export function createInflight(maxAgeMs: number, now: () => number = Date.now): Inflight {
  const m = new Map<string, { p: Promise<unknown>; at: number }>();
  return {
    run<T>(key: string, start: () => Promise<T>): Promise<T> {
      const cur = m.get(key);
      if (cur && now() - cur.at < maxAgeMs) return cur.p as Promise<T>;
      const entry = { p: undefined as unknown as Promise<T>, at: now() };
      entry.p = start().finally(() => {
        if (m.get(key) === entry) m.delete(key);
      });
      m.set(key, entry);
      return entry.p;
    },
  };
}
