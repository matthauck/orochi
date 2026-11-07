import { describe, expect, it } from 'vitest';
import {
  MAX_ATTACHMENTS,
  MAX_ATTACHMENT_BYTES,
  canSendMessage,
  formatBytes,
  imageCountLabel,
  imageFiles,
  imageItems,
  isAllowedImage,
  planAdd,
} from './attachments';

const img = (type = 'image/png', size = 1000, name = 'a.png') => ({ type, size, name });

describe('imageItems', () => {
  it('keeps only image files and ignores plain text paste', () => {
    const items = [
      { kind: 'string', type: 'text/plain', getAsFile: () => null },
      { kind: 'file', type: 'image/png', getAsFile: () => 'png' },
      { kind: 'file', type: 'application/pdf', getAsFile: () => 'pdf' },
      { kind: 'file', type: 'image/jpeg', getAsFile: () => null },
    ];
    expect(imageItems(items)).toEqual(['png']);
    expect(imageItems([{ kind: 'string', type: 'text/plain', getAsFile: () => null }])).toEqual([]);
    expect(imageItems(null)).toEqual([]);
  });
});

describe('imageFiles', () => {
  it('filters dropped files by image type', () => {
    const f = [img('image/gif'), img('text/plain'), img('image/webp')];
    expect(imageFiles(f).map((x) => x.type)).toEqual(['image/gif', 'image/webp']);
  });
});

describe('planAdd', () => {
  it('accepts supported images', () => {
    const r = planAdd(0, [img(), img('image/jpeg'), img('image/gif'), img('image/webp')]);
    expect(r.accepted).toHaveLength(4);
    expect(r.error).toBeNull();
  });
  it('rejects unsupported types and oversized images with a message, keeping the rest', () => {
    const r = planAdd(0, [img('image/svg+xml', 10, 'x.svg'), img('image/png', MAX_ATTACHMENT_BYTES + 1, 'big.png'), img()]);
    expect(r.accepted).toHaveLength(1);
    expect(r.error).toContain('x.svg');
    expect(r.error).toContain('big.png');
    expect(r.error).toContain('5.0 MB');
  });
  it('caps the count including what is already pending', () => {
    const r = planAdd(MAX_ATTACHMENTS - 1, [img(), img(), img()]);
    expect(r.accepted).toHaveLength(1);
    expect(r.error).toBe(`at most ${MAX_ATTACHMENTS} images per message`);
  });
  it('accepts exactly the size limit and rejects empty files', () => {
    expect(planAdd(0, [img('image/png', MAX_ATTACHMENT_BYTES)]).accepted).toHaveLength(1);
    expect(planAdd(0, [img('image/png', 0, 'z.png')]).error).toContain('empty');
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
    expect(imageCountLabel(1)).toBe('1 image');
    expect(imageCountLabel(3)).toBe('3 images');
    expect(isAllowedImage('IMAGE/PNG')).toBe(true);
    expect(isAllowedImage('image/bmp')).toBe(false);
  });
});
