import { describe, expect, it } from 'vitest';
import { createInflight } from './inflight';

describe('createInflight', () => {
  it('shares one request among concurrent callers and clears it when it settles', async () => {
    const f = createInflight(1000);
    let calls = 0;
    let done!: (v: number) => void;
    const start = () => { calls++; return new Promise<number>((r) => (done = r)); };
    const a = f.run('k', start);
    const b = f.run('k', start);
    expect(b).toBe(a);
    done(1);
    expect(await a).toBe(1);
    await f.run('k', async () => { calls++; return 2; });
    expect(calls).toBe(2);
  });

  it('a request that hangs past maxAge no longer blocks new ones', async () => {
    let t = 0;
    const f = createInflight(1000, () => t);
    f.run('k', () => new Promise<number>(() => {})); // never settles
    t = 500;
    let fresh = false;
    f.run('k', () => { fresh = true; return Promise.resolve(1); });
    expect(fresh).toBe(false);
    t = 1500;
    expect(await f.run('k', async () => 7)).toBe(7);
  });

  it('a failure clears the entry so a retry runs', async () => {
    const f = createInflight(1000);
    await expect(f.run('k', () => Promise.reject(new Error('x')))).rejects.toThrow('x');
    expect(await f.run('k', async () => 3)).toBe(3);
  });
});
