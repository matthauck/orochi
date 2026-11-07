// Pure helpers for image attachments in the message box (paste / drop). No DOM access here.

/** Per image. The daemon accepts up to 10 MB; the client stays well below it. */
export const MAX_ATTACHMENT_BYTES = 5 * 1024 * 1024;
export const MAX_ATTACHMENTS = 6;
export const ATTACHMENT_TYPES = ['image/png', 'image/jpeg', 'image/gif', 'image/webp'] as const;

export function isAllowedImage(type: string): boolean {
  return (ATTACHMENT_TYPES as readonly string[]).includes(type.toLowerCase());
}

export function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${Math.round(n / 1024)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

/** Minimal shape of a `File`, so tests do not need the DOM. */
export interface FileLike {
  type: string;
  size: number;
  name?: string;
}

/** Minimal shape of a `DataTransferItem`. */
export interface ItemLike<F> {
  kind: string;
  type: string;
  getAsFile(): F | null;
}

/** Image files on the clipboard / drag data (`kind: 'file'`, `image/*`). Plain text items are ignored. */
export function imageItems<F>(items: ArrayLike<ItemLike<F>> | null | undefined): F[] {
  const out: F[] = [];
  if (!items) return out;
  for (let i = 0; i < items.length; i++) {
    const it = items[i];
    if (it.kind !== 'file' || !it.type.toLowerCase().startsWith('image/')) continue;
    const f = it.getAsFile();
    if (f) out.push(f);
  }
  return out;
}

/** Files of a drop that look like images (by type), for the drag-over highlight and the drop itself. */
export function imageFiles<F extends FileLike>(files: ArrayLike<F> | null | undefined): F[] {
  const out: F[] = [];
  if (!files) return out;
  for (let i = 0; i < files.length; i++) if (files[i].type.toLowerCase().startsWith('image/')) out.push(files[i]);
  return out;
}

export interface AddResult<F> {
  accepted: F[];
  /** One message for the user, or null when everything was accepted. */
  error: string | null;
}

/** Decide which of `incoming` can be added to `existing` already pending, in order. */
export function planAdd<F extends FileLike>(existing: number, incoming: F[]): AddResult<F> {
  const accepted: F[] = [];
  const problems: string[] = [];
  for (const f of incoming) {
    const label = f.name || 'image';
    if (!isAllowedImage(f.type)) {
      problems.push(`${label}: only PNG, JPEG, GIF and WebP images are supported`);
    } else if (f.size > MAX_ATTACHMENT_BYTES) {
      problems.push(`${label} is ${formatBytes(f.size)}; the limit is ${formatBytes(MAX_ATTACHMENT_BYTES)} per image`);
    } else if (existing + accepted.length >= MAX_ATTACHMENTS) {
      problems.push(`at most ${MAX_ATTACHMENTS} images per message`);
      break;
    } else if (f.size === 0) {
      problems.push(`${label} is empty`);
    } else {
      accepted.push(f);
    }
  }
  return { accepted, error: problems.length ? [...new Set(problems)].join('; ') : null };
}

/** A message can be sent with no text when at least one image is attached. */
export function canSendMessage(text: string, attachments: number, busy: boolean): boolean {
  return !busy && (text.trim().length > 0 || attachments > 0);
}

/** `[N image(s)]` for compact lists (queued messages). */
export function imageCountLabel(n: number): string {
  return n === 1 ? '1 image' : `${n} images`;
}
