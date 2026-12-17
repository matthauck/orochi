// Hash routes for deep links (also used by ntfy notifications, docs/api-m3.md "Notifications").
//   #/inbox   #/task/<id>[/diff|/terminal|/pr]   #/task/<id>/agent/<tool_use_id>   #/pr/<forge>/<owner>/<repo>/<number>   #/rules   #/repos   #/forge

import type { Tab } from './tabs';
import type { PrRef } from './types';

export type Route =
  | { kind: 'inbox' }
  /** `tab` is only set by the URL (`/diff`); absent means "unspecified", `transcript` is the default. */
  /** `agent`: one subagent's conversation (its Agent call's `tool_use_id`), shown in the transcript tab. */
  | { kind: 'task'; id: string; tab?: Tab; agent?: string }
  | { kind: 'pr'; ref: PrRef }
  | { kind: 'rules' }
  | { kind: 'repos' }
  | { kind: 'forge' }
  | { kind: 'none' };

export function parseHash(hash: string): Route {
  const h = hash.replace(/^#/, '').replace(/^\/+/, '').replace(/[?].*$/, '');
  if (!h) return { kind: 'none' };
  let seg: string[];
  try {
    seg = h.split('/').map(decodeURIComponent);
  } catch {
    return { kind: 'none' };
  }
  while (seg.length && seg[seg.length - 1] === '') seg.pop();
  if (seg[0] === 'inbox' && seg.length === 1) return { kind: 'inbox' };
  if (seg[0] === 'task' && seg.length === 2 && seg[1]) return { kind: 'task', id: seg[1], tab: 'transcript' };
  if (seg[0] === 'task' && seg.length === 3 && seg[1] && (seg[2] === 'diff' || seg[2] === 'transcript' || seg[2] === 'terminal' || seg[2] === 'pr' || seg[2] === 'report')) {
    return { kind: 'task', id: seg[1], tab: seg[2] };
  }
  if (seg[0] === 'task' && seg.length === 4 && seg[1] && seg[2] === 'agent' && seg[3]) {
    return { kind: 'task', id: seg[1], tab: 'transcript', agent: seg[3] };
  }
  if (seg[0] === 'rules' && seg.length === 1) return { kind: 'rules' };
  if (seg[0] === 'repos' && seg.length === 1) return { kind: 'repos' };
  if (seg[0] === 'forge' && seg.length === 1) return { kind: 'forge' };
  if (seg[0] === 'pr' && seg.length === 5) {
    const number = Number(seg[4]);
    if (seg[1] && seg[2] && seg[3] && Number.isInteger(number) && number > 0) {
      return { kind: 'pr', ref: { forge: seg[1], owner: seg[2], repo: seg[3], number } };
    }
  }
  return { kind: 'none' };
}

export function formatRoute(r: Route): string {
  const e = encodeURIComponent;
  switch (r.kind) {
    case 'inbox': return '#/inbox';
    case 'rules': return '#/rules';
    case 'repos': return '#/repos';
    case 'forge': return '#/forge';
    case 'task':
      if (r.agent && (r.tab ?? 'transcript') === 'transcript') return `#/task/${e(r.id)}/agent/${e(r.agent)}`;
      return r.tab === 'diff' || r.tab === 'terminal' || r.tab === 'pr' || r.tab === 'report' ? `#/task/${e(r.id)}/${r.tab}` : `#/task/${e(r.id)}`;
    case 'pr': return `#/pr/${e(r.ref.forge)}/${e(r.ref.owner)}/${e(r.ref.repo)}/${r.ref.number}`;
    default: return '';
  }
}
