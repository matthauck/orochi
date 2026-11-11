// Mock-mode only: wrap the mock Api so every call takes a realistic round trip and is logged.
// Enable with `?latency=120` in the URL (stored in localStorage `orochi.mockLatency`; `?latency=0` clears it).
// `window.__apiLog` collects `{ method, args, at }` for measuring how many requests a navigation costs.

import type { Api } from './api';

function latencyMs(): number {
  try {
    if (typeof location !== 'undefined') {
      const q = new URL(location.href).searchParams.get('latency');
      if (q !== null) {
        if (q === '0') localStorage.removeItem('orochi.mockLatency');
        else localStorage.setItem('orochi.mockLatency', q);
      }
    }
    const v = Number(localStorage.getItem('orochi.mockLatency'));
    return Number.isFinite(v) && v > 0 ? v : 0;
  } catch {
    return 0;
  }
}

export function withMockLatency(api: Api): Api {
  const ms = latencyMs();
  const log: Array<{ method: string; args: string; at: number }> = [];
  if (typeof window !== 'undefined') (window as unknown as { __apiLog: typeof log }).__apiLog = log;
  return new Proxy(api, {
    get(target, prop, recv) {
      const v = Reflect.get(target, prop, recv);
      if (typeof v !== 'function' || prop === 'connectEvents') return v;
      return async (...args: unknown[]) => {
        log.push({ method: String(prop), args: JSON.stringify(args).slice(0, 80), at: Math.round(performance.now()) });
        if (ms > 0) await new Promise((r) => setTimeout(r, ms));
        return (v as (...a: unknown[]) => unknown).apply(target, args);
      };
    },
  });
}
