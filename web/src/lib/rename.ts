// Pure validation for task titles; mirrors the daemon (trimmed, non-empty, <= 200 chars, one line).

export const MAX_TITLE = 200;

export type TitleCheck = { ok: true; title: string } | { ok: false; error: string };

export function cleanTitle(raw: string): TitleCheck {
  const title = raw.trim();
  if (!title) return { ok: false, error: 'Title cannot be empty' };
  if (/[\r\n]/.test(title)) return { ok: false, error: 'Title must be a single line' };
  if ([...title].length > MAX_TITLE) return { ok: false, error: `Title must be at most ${MAX_TITLE} characters` };
  return { ok: true, title };
}
