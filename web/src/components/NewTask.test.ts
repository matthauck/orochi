import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ui } from '../lib/app.svelte';
import { LOST_IMAGE } from '../lib/pendingFiles.svelte';
import NewTask from './NewTask.svelte';

let app: ReturnType<typeof mount>;
beforeEach(() => {
  URL.createObjectURL = vi.fn(() => 'blob:x');
  URL.revokeObjectURL = vi.fn();
  ui.newTask = { open: true, repoId: 'R1', prompt: '', followUp: null };
  app = mount(NewTask, { target: document.body });
  flushSync();
});
afterEach(() => unmount(app));

const box = () => document.querySelector<HTMLTextAreaElement>('.pwrap textarea')!;
/** Paste `text` and `files`; returns whether the browser's own insert was prevented. */
function paste(text: string, files: File[] = []): boolean {
  const e = new Event('paste', { bubbles: true, cancelable: true });
  const items = files.map((f) => ({ kind: 'file', type: f.type, getAsFile: () => f }));
  Object.assign(e, { clipboardData: { items, getData: () => text } });
  box().dispatchEvent(e);
  flushSync();
  return e.defaultPrevented;
}

describe('New task paste', () => {
  it('attaches a pasted screenshot, which can be removed', () => {
    expect(paste('', [new File(['x'], 'image.png', { type: 'image/png' })])).toBe(true);
    expect(document.querySelectorAll('.thumb img')).toHaveLength(1);
    document.querySelector<HTMLButtonElement>('.thumb .rm')!.click();
    flushSync();
    expect(document.querySelectorAll('.thumb')).toHaveLength(0);
  });

  it('leaves plain text to the browser', () => {
    expect(paste('hello')).toBe(false);
  });

  it('says so when the image of copied rich text cannot be read, and drops its mark', async () => {
    expect(paste('see \uFFFC here')).toBe(true);
    await Promise.resolve();
    flushSync();
    expect(box().value).toBe('see  here');
    expect(document.querySelector('[role=alert]')?.textContent).toBe(LOST_IMAGE);
  });
});
