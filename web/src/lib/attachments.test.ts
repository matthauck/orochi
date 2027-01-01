import { describe, expect, it } from 'vitest';
import {
  MAX_ATTACHMENTS,
  MAX_FILE_BYTES,
  MAX_IMAGE_BYTES,
  attachmentCountLabel,
  canSendMessage,
  fileBadge,
  fileItems,
  formatBytes,
  isInlineImage,
  opensInBrowser,
  planAdd,
  shownAttachmentIds,
  stripImageMarks,
} from './attachments';
import type { TranscriptEntry } from './types';

const img = (type = 'image/png', size = 1000, name = 'a.png') => ({ type, size, name });

describe('fileItems', () => {
  it('keeps files of any type and ignores plain text paste', () => {
    const items = [
      { kind: 'string', type: 'text/plain', getAsFile: () => null },
      { kind: 'file', type: 'image/png', getAsFile: () => 'png' },
      { kind: 'file', type: 'application/pdf', getAsFile: () => 'pdf' },
      { kind: 'file', type: 'image/jpeg', getAsFile: () => null },
    ];
    expect(fileItems(items)).toEqual(['png', 'pdf']);
    expect(fileItems([{ kind: 'string', type: 'text/plain', getAsFile: () => null }])).toEqual([]);
    expect(fileItems(null)).toEqual([]);
  });
});

describe('planAdd', () => {
  it('accepts images and any other file type', () => {
    const r = planAdd(0, [img(), img('image/svg+xml', 10, 'x.svg'), img('application/pdf', 10, 'a.pdf'), img('', 10, 'notes.md')]);
    expect(r.accepted).toHaveLength(4);
    expect(r.error).toBeNull();
  });
  it('applies the image limit to inline images and the file limit to the rest', () => {
    const r = planAdd(0, [
      img('image/png', MAX_IMAGE_BYTES + 1, 'big.png'),
      img('application/pdf', MAX_IMAGE_BYTES + 1, 'ok.pdf'),
      img('application/pdf', MAX_FILE_BYTES + 1, 'huge.pdf'),
    ]);
    expect(r.accepted.map((f) => f.name)).toEqual(['ok.pdf']);
    expect(r.error).toContain('big.png');
    expect(r.error).toContain('5.0 MB per image');
    expect(r.error).toContain('huge.pdf');
    expect(r.error).toContain('50.0 MB per file');
  });
  it('caps the count including what is already pending', () => {
    const r = planAdd(MAX_ATTACHMENTS - 1, [img(), img(), img()]);
    expect(r.accepted).toHaveLength(1);
    expect(r.error).toBe(`at most ${MAX_ATTACHMENTS} attachments per message`);
  });
  it('accepts exactly the size limit and rejects empty files (and folders)', () => {
    expect(planAdd(0, [img('image/png', MAX_IMAGE_BYTES)]).accepted).toHaveLength(1);
    expect(planAdd(0, [img('', 0, 'dir')]).error).toContain('dir is empty');
  });
});

describe('misc', () => {
  it('allows sending with attachments and no text', () => {
    expect(canSendMessage('', 0, false)).toBe(false);
    expect(canSendMessage('   ', 0, false)).toBe(false);
    expect(canSendMessage('', 1, false)).toBe(true);
    expect(canSendMessage('hi', 0, false)).toBe(true);
    expect(canSendMessage('hi', 2, true)).toBe(false);
  });
  it('formats', () => {
    expect(formatBytes(500)).toBe('500 B');
    expect(formatBytes(2048)).toBe('2 KB');
    expect(formatBytes(5 * 1024 * 1024)).toBe('5.0 MB');
    expect(isInlineImage('IMAGE/PNG')).toBe(true);
    expect(isInlineImage('image/svg+xml')).toBe(false);
  });
  it('labels counts by kind', () => {
    const t = (media_type: string) => ({ media_type });
    expect(attachmentCountLabel([t('image/png')])).toBe('1 image');
    expect(attachmentCountLabel([t('application/pdf'), t('text/plain')])).toBe('2 files');
    expect(attachmentCountLabel([t('image/png'), t('image/gif'), t('application/pdf')])).toBe('2 images, 1 file');
  });
  it('badges files', () => {
    expect(fileBadge('spec.pdf', 'application/pdf')).toBe('PDF');
    expect(fileBadge('notes.md', 'text/markdown')).toBe('MD');
    expect(fileBadge('README', 'text/markdown')).toBe('FILE');
    expect(fileBadge(undefined, 'application/json')).toBe('JSON');
    expect(fileBadge(undefined, 'application/octet-stream')).toBe('FILE');
    expect(fileBadge('archive.tar.gz', 'application/gzip')).toBe('GZ');
  });
  it('opens only script-free types in the browser', () => {
    expect(opensInBrowser('application/pdf')).toBe(true);
    expect(opensInBrowser('image/png')).toBe(true);
    expect(opensInBrowser('text/plain')).toBe(true);
    expect(opensInBrowser('text/html')).toBe(false);
    expect(opensInBrowser('image/svg+xml')).toBe(false);
  });
});

describe('stripImageMarks', () => {
  it('drops the marks of images in copied rich text', () => {
    expect(stripImageMarks('a\uFFFCb\n\uFFFC')).toEqual({ text: 'ab\n', images: 2 });
    expect(stripImageMarks('\uFFFC\n')).toEqual({ text: '', images: 1 });
    expect(stripImageMarks(' \n')).toEqual({ text: ' \n', images: 0 });
  });
});

describe('shownAttachmentIds', () => {
  const um = (seq: number, ids: string[], withdrawn = false) =>
    ({ seq, task_id: 'T', session_id: null, ts: '', type: 'user_message', text: '', queued: false, withdrawn, attachments: ids.map((id) => ({ id, media_type: 'image/png', size: 1 })) }) as TranscriptEntry;
  it('collects the attachments of messages, not of withdrawn ones', () => {
    expect([...shownAttachmentIds([um(1, ['a', 'b']), um(2, ['c'], true), um(3, ['d'])])]).toEqual(['a', 'b', 'd']);
    expect(shownAttachmentIds(undefined).size).toBe(0);
  });
});
