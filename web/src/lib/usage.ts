// Pure formatting + thresholds for a task's context meter and cost (TaskView.usage, docs/api.md).

import type { TaskUsage, TaskView } from './types';

/** Context fill levels: warn above 80%, err above 95%. */
export const WARN_PCT = 80;
export const ERR_PCT = 95;

export type ContextLevel = 'ok' | 'warn' | 'err';

export function contextLevel(pct: number | null | undefined): ContextLevel {
  if (pct == null) return 'ok';
  return pct > ERR_PCT ? 'err' : pct > WARN_PCT ? 'warn' : 'ok';
}

/** 842 -> "842", 84100 -> "84.1k", 1_200_000 -> "1.2M" (one decimal below 100 of a unit). */
export function formatTokens(n: number): string {
  const unit = (v: number, s: string) => `${v >= 100 ? Math.round(v) : Math.round(v * 10) / 10}${s}`;
  if (n >= 999_950) return unit(n / 1_000_000, 'M');
  if (n >= 1000) return unit(n / 1000, 'k');
  return String(n);
}

/** "$0.42"; sub-cent amounts "<$0.01"; nothing spent "—"; large amounts without cents. */
export function formatCost(usd: number | null | undefined): string {
  if (usd == null || !(usd > 0)) return '—';
  if (usd < 0.01) return '<$0.01';
  if (usd >= 100) return `$${Math.round(usd)}`;
  return `$${usd.toFixed(2)}`;
}

/** The figure shown next to "Context", or null when there is no context yet. */
export function contextLabel(u: TaskUsage | null | undefined): string | null {
  if (!u || u.context_tokens == null) return null;
  if (u.context_pct == null) return formatTokens(u.context_tokens);
  const pct = u.context_pct >= 10 ? Math.round(u.context_pct) : Math.round(u.context_pct * 10) / 10;
  return `${u.context_window_assumed ? '~' : ''}${pct}%`;
}

export function contextTitle(u: TaskUsage): string {
  if (u.context_tokens == null) return 'No context yet: it appears after the first reply.';
  const used = formatTokens(u.context_tokens);
  const base = u.context_window ? `${used} / ${formatTokens(u.context_window)} tokens` : `${used} tokens`;
  const assumed = u.context_window_assumed ? ' (window size assumed: the harness did not report it)' : '';
  return `Context ${base}${assumed}. The size of the last prompt. Claude compacts automatically near the limit, and the figure drops afterwards.`;
}

export function costTitle(u: TaskUsage): string {
  return [
    `Cost ${formatCost(u.cost_usd)} across this task's sessions.`,
    `${formatTokens(u.input_tokens)} input, ${formatTokens(u.output_tokens)} output, ${formatTokens(u.cache_read_tokens)} cache read, ${formatTokens(u.cache_write_tokens)} cache write tokens.`,
  ].join(' ');
}

/** Sum of task costs (e.g. the visible tasks), for the status bar. */
export function totalCost(tasks: Pick<TaskView, 'usage'>[]): number {
  return tasks.reduce((s, t) => s + (t.usage?.cost_usd ?? 0), 0);
}
