// Pure helpers for attachments in the message box (paste / drop / pick). No DOM access here.
//
// PNG/JPEG/GIF/WebP images are sent to the agent inline; every other file (PDF, text, ...) is
// stored by the daemon and referenced by path, and the agent reads it itself.
import type { TranscriptEntry } from './types';

/** Per inline image. The daemon accepts up to 10 MB; the client stays well below it. */
export const MAX_IMAGE_BYTES = 5 * 1024 * 1024;
/** Per other file (the daemon's limit). */
export const MAX_FILE_BYTES = 50 * 1024 * 1024;
export const MAX_ATTACHMENTS = 10;
export const INLINE_IMAGE_TYPES = ['image/png', 'image/jpeg', 'image/gif', 'image/webp'] as const;

/** Sent to the agent as an image (shown as a thumbnail) rather than as a file path. */
export function isInlineImage(type: string): boolean {
  return (INLINE_IMAGE_TYPES as readonly string[]).includes(type.toLowerCase());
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

/** Files on the clipboard (`kind: 'file'`): screenshots, files copied in a file manager. Plain text items are ignored. */
export function fileItems<F>(items: ArrayLike<ItemLike<F>> | null | undefined): F[] {
  const out: F[] = [];
  if (!items) return out;
  for (let i = 0; i < items.length; i++) {
    const it = items[i];
    if (it.kind !== 'file') continue;
    const f = it.getAsFile();
    if (f) out.push(f);
  }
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
    const image = isInlineImage(f.type);
    const label = f.name || (image ? 'image' : 'file');
    const limit = image ? MAX_IMAGE_BYTES : MAX_FILE_BYTES;
    if (f.size > limit) {
      problems.push(`${label} is ${formatBytes(f.size)}; the limit is ${formatBytes(limit)} per ${image ? 'image' : 'file'}`);
    } else if (existing + accepted.length >= MAX_ATTACHMENTS) {
      problems.push(`at most ${MAX_ATTACHMENTS} attachments per message`);
      break;
    } else if (f.size === 0) {
      // Also what a dropped folder looks like.
      problems.push(`${label} is empty (folders cannot be attached)`);
    } else {
      accepted.push(f);
    }
  }
  return { accepted, error: problems.length ? [...new Set(problems)].join('; ') : null };
}

/** A message can be sent with no text when at least one file is attached. */
export function canSendMessage(text: string, attachments: number, busy: boolean): boolean {
  return !busy && (text.trim().length > 0 || attachments > 0);
}

/** Ids of the attachments on messages the transcript shows (withdrawn ones do not count). */
export function shownAttachmentIds(entries: readonly TranscriptEntry[] | undefined): Set<string> {
  const ids = new Set<string>();
  for (const e of entries ?? []) {
    if (e.type === 'user_message' && !e.withdrawn) for (const a of e.attachments ?? []) ids.add(a.id);
  }
  return ids;
}

/** `1 image`, `2 files`, `1 image, 2 files` for compact lists (queued messages). */
export function attachmentCountLabel(atts: ReadonlyArray<{ media_type: string }>): string {
  const images = atts.filter((a) => isInlineImage(a.media_type)).length;
  const files = atts.length - images;
  const parts: string[] = [];
  if (images) parts.push(images === 1 ? '1 image' : `${images} images`);
  if (files) parts.push(files === 1 ? '1 file' : `${files} files`);
  return parts.join(', ');
}

/** Short badge for a file chip: the extension (`PDF`, `MD`), else from the media type. */
export function fileBadge(name: string | undefined, mediaType: string): string {
  const ext = name?.includes('.') ? name.slice(name.lastIndexOf('.') + 1) : '';
  if (ext && ext.length <= 5) return ext.toUpperCase();
  const sub = mediaType.split('/')[1] ?? '';
  if (mediaType === 'application/octet-stream' || !sub) return 'FILE';
  const short = sub.replace(/^x-/, '').split(/[.+-]/).pop() ?? '';
  return short && short.length <= 5 ? short.toUpperCase() : 'FILE';
}

/** Whether the web client opens the file in a new tab (blob URL) rather than saving it. Only
 *  types a browser renders without running page scripts: images (not SVG), PDFs, plain text. */
export function opensInBrowser(mediaType: string): boolean {
  const m = mediaType.toLowerCase();
  return isInlineImage(m) || m === 'application/pdf' || m === 'text/plain';
}

/** Drop the marks (U+FFFC) macOS puts in plain text where the copied rich text had an image. */
export function stripImageMarks(text: string): { text: string; images: number } {
  const images = text.split('\uFFFC').length - 1;
  if (!images) return { text, images };
  // Text that was only images leaves nothing, not blank lines.
  const rest = text.replaceAll('\uFFFC', '');
  return { text: rest.trim() ? rest : '', images };
}
