// Files waiting in a message box (composer, New task) until the message is sent.
import { fileItems, isInlineImage, planAdd, stripImageMarks } from './attachments';
import { richPasteImages } from './host';
import type { AttachmentRef } from './types';

/** `url` (a preview blob URL) only for inline images; other files show as a chip. `ref` once uploaded. */
export type PendingFile = { key: number; file: File; url?: string; ref?: AttachmentRef };

export const LOST_IMAGE = 'The copied image is in a format this browser cannot read. Paste a screenshot of it, or attach the file';

export class PendingFiles {
  items: PendingFile[] = $state([]);
  error = $state('');
  #next = 1;
  #timer: ReturnType<typeof setTimeout> | undefined;

  showError(msg: string | null) {
    clearTimeout(this.#timer);
    this.error = msg ?? '';
    if (msg) this.#timer = setTimeout(() => (this.error = ''), 8000);
  }
  add(files: File[]) {
    if (!files.length) return;
    const r = planAdd(this.items.length, files);
    this.showError(r.error);
    for (const file of r.accepted) this.items.push({ key: this.#next++, file, url: isInlineImage(file.type) ? URL.createObjectURL(file) : undefined });
  }
  remove(keys: number[]) {
    for (const p of this.items) if (keys.includes(p.key) && p.url) URL.revokeObjectURL(p.url);
    this.items = this.items.filter((p) => !keys.includes(p.key));
    this.showError(null);
  }
  clear() {
    this.remove(this.items.map((p) => p.key));
  }
  /** Upload what is not uploaded yet; false when one failed (its ref stays unset, the others keep theirs for a retry). */
  async upload(items: PendingFile[], one: (f: File) => Promise<AttachmentRef | null>): Promise<boolean> {
    for (const p of items) {
      p.ref ??= (await one(p.file)) ?? undefined;
      if (!p.ref) return false;
    }
    return true;
  }
  /**
   * Take the files out of a paste. Returns the text left for the caller to insert, or null when the
   * paste needs nothing more (it was files). `changed`: the browser's own insert was prevented.
   */
  paste(e: ClipboardEvent): { text: string; changed: boolean } | null {
    const files = fileItems<File>(e.clipboardData?.items);
    if (files.length) {
      e.preventDefault();
      this.add(files);
      return null;
    }
    const raw = e.clipboardData?.getData('text/plain') ?? '';
    const { text, images } = stripImageMarks(raw);
    if (!images) return { text, changed: false };
    // Rich text with images (macOS Notes, TextEdit, Mail): the browser gets only a mark for each.
    e.preventDefault();
    void richPasteImages(raw).then((got) => (got.length ? this.add(got) : this.showError(LOST_IMAGE)));
    return { text, changed: true };
  }
}

/** Insert `text` at the caret of a bound textarea, as typing would. */
export function insertAtCaret(el: HTMLTextAreaElement, text: string) {
  if (!text) return;
  el.setRangeText(text, el.selectionStart, el.selectionEnd, 'end');
  el.dispatchEvent(new Event('input', { bubbles: true }));
}
