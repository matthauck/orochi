// `[pr_commands]` editor helpers (docs/configuration.md "PR commands"). Pure.
import type { PrCommandKey, PrCommands } from './types';

export const PR_COMMAND_FIELDS: { key: PrCommandKey; label: string; help: string }[] = [
  { key: 'review', label: 'Review', help: 'Sent by "Start review" on a PR.' },
  { key: 're_review', label: 'Re-review', help: 'Sent to your open review session when the PR gets new commits.' },
  { key: 'respond', label: 'Triage review feedback', help: "Sent to your PR's open work session when someone reviews it (never starts one) (and by \"Address feedback\")." },
  { key: 'ci_finished', label: 'CI finished', help: "Sent to your PR's work session when CI finishes, if the agent said it was waiting." },
  { key: 'conflicts', label: 'Merge conflicts', help: "Sent to your PR's open work session when the PR starts conflicting with its base, instead of a notification." },
];

/**
 * The message a value becomes (mirrors the daemon's `rules::agent_prompt`): `/cmd <url>`,
 * `<text> <url>` when the text ends in punctuation, else `<text>: <url>`.
 */
export function prMessage(value: string, url: string): string {
  const p = value.trim();
  if (!p) return url;
  if (p.includes('\n') && !p.startsWith('/')) return `${p}\n\n${url}`;
  if (p.startsWith('/') || /[:.?!;,]$/.test(p)) return `${p} ${url}`;
  return `${p}: ${url}`;
}

/** The keys whose draft differs from the saved value (trimmed), for a minimal `PUT`. */
export function changedPrCommands(saved: PrCommands, draft: Record<PrCommandKey, string>): Partial<Record<PrCommandKey, string>> {
  const out: Partial<Record<PrCommandKey, string>> = {};
  for (const { key } of PR_COMMAND_FIELDS) if (draft[key].trim() !== saved[key].trim()) out[key] = draft[key].trim();
  return out;
}

/** Why a value cannot be saved, if it cannot (the daemon refuses the same). */
export function prCommandError(value: string): string | null {
  if (value.includes('{{')) return 'Static text only: no {{...}} variables (orochi appends the PR URL).';
  if (value.includes('\n')) return 'One line only.';
  return null;
}
