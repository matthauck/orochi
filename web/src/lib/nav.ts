// Pure navigation helpers: the route is the single source of truth for what the pane shows, and
// the list cursor is a stable item *key* (never a bare index) so live inserts can't move it.

import type { ListItem } from './lists';
import { prKey } from './reduce';
import { formatRoute, type Route } from './router';

/**
 * The route a list row opens: a PR row that has a linked task opens that task on its PR tab; otherwise
 * PR > task (same precedence as clicking the row).
 */
export function openTarget(it: Pick<ListItem, 'pr' | 'taskId'> & { inbox?: { group?: string } | null }): Route | null {
  // A task row that needs me and also carries `pr` (review requested, folded in by the daemon) opens the
  // transcript; a PR row linked to a task opens that task on its PR tab.
  if (it.pr && it.taskId) return { kind: 'task', id: it.taskId, ...(it.inbox?.group === 'agent_needs_me' ? {} : { tab: 'pr' as const }) };
  if (it.pr) return { kind: 'pr', ref: it.pr };
  if (it.taskId) return { kind: 'task', id: it.taskId };
  return null;
}

export function routeEquals(a: Route | null, b: Route | null): boolean {
  if (!a || !b) return a === b;
  if (a.kind !== b.kind) return false;
  switch (a.kind) {
    case 'task': return b.kind === 'task' && a.id === b.id; // the tab is not part of identity
    case 'pr': return b.kind === 'pr' && prKey(a.ref) === prKey(b.ref);
    default: return true;
  }
}

/** Is this row the one the pane currently shows? Only the row that *opens* the route counts. */
export function isOpenRow(it: Pick<ListItem, 'pr' | 'taskId'> & { inbox?: { group?: string } | null }, route: Route): boolean {
  if (route.kind === 'none' || route.kind === 'inbox' || route.kind === 'rules' || route.kind === 'repos' || route.kind === 'forge') return false;
  return routeEquals(openTarget(it), route);
}

/** Index of the first row that is open for `route`, or -1. */
export function indexForRoute(items: Array<Pick<ListItem, 'pr' | 'taskId'> & { inbox?: { group?: string } | null }>, route: Route): number {
  return items.findIndex((i) => isOpenRow(i, route));
}

/**
 * Index of the row with `key`, or -1. Rows are rebuilt on every read of the list, so object identity
 * (`indexOf(row)`) never matches a row taken from another build: always look rows up by key.
 */
export function indexForKey(items: ReadonlyArray<{ key: string }>, key: string): number {
  return items.findIndex((i) => i.key === key);
}

/**
 * Where the cursor is now: the row with `key`; if it vanished, the row that took its place
 * (`fallback`, its last known index) clamped into range. -1 only for an empty list.
 */
export function resolveCursor(keys: readonly string[], key: string | null, fallback: number): number {
  if (keys.length === 0) return -1;
  if (key !== null) {
    const i = keys.indexOf(key);
    if (i >= 0) return i;
  }
  return Math.max(0, Math.min(keys.length - 1, fallback));
}

/** Move the cursor by `delta` rows (clamped), returning the new index. */
export function stepCursor(keys: readonly string[], key: string | null, fallback: number, delta: number): number {
  const cur = resolveCursor(keys, key, fallback);
  if (cur < 0) return -1;
  return Math.max(0, Math.min(keys.length - 1, cur + delta));
}

/** Hash for a route; `none` is the bare `#/` so Back to the start page clears the pane. */
export const hashFor = (r: Route): string => (r.kind === 'none' ? '#/' : formatRoute(r));
