import { describe, expect, it } from 'vitest';
import { acceptEmoji, emojiFor, emojiParts, emojiTrigger, emojify, filterEmoji } from './emoji';
import { renderMarkdown } from './format';

describe('emoji', () => {
  it('replaces known shortcodes and leaves the rest', () => {
    expect(emojify('ship it :squirrel: :tada::+1:')).toBe('ship it 🐿️ 🎉👍');
    // An image emoji is left for the renderer.
    expect(emojify(':shipit:')).toBe(':shipit:');
    expect(emojify('at 10:30:45 and :nope: and a:b')).toBe('at 10:30:45 and :nope: and a:b');
    expect(emojiFor('THUMBSUP')).toBe('👍');
  });

  it('renders in markdown but not in code or links', () => {
    expect(renderMarkdown('done :white_check_mark:')).toContain('done ✅');
    expect(renderMarkdown('`:tada:`')).toContain('<code>:tada:</code>');
    expect(renderMarkdown('see https://x.test/a:tada:b')).toContain('https://x.test/a:tada:b');
  });

  it('renders :shipit: as the squirrel image', () => {
    const html = renderMarkdown('ok :shipit: :tada:');
    expect(html).toMatch(/<img class="emoji-img" src="[^"]+" alt=":shipit:"/);
    expect(html).toContain('🎉');
    expect(renderMarkdown('`:shipit:`')).toContain('<code>:shipit:</code>');
    const parts = emojiParts('go :ShipIt: now :+1:');
    expect(parts.map((p) => ('img' in p ? `[${p.name}]` : p.text))).toEqual(['go ', '[shipit]', ' now 👍']);
  });

  it('triggers on a colon word of two letters or more', () => {
    expect(emojiTrigger(':ta', 3)).toEqual({ start: 0, end: 3, query: 'ta' });
    expect(emojiTrigger('hi :sh', 6)).toEqual({ start: 3, end: 6, query: 'sh' });
    expect(emojiTrigger('hi :s', 5)).toBeNull();
    expect(emojiTrigger('10:30', 5)).toBeNull();
    expect(emojiTrigger('http://x', 8)).toBeNull();
  });

  it('lists prefix matches first and accepts the glyph', () => {
    expect(filterEmoji('ship').map((i) => i.name).slice(0, 2)).toEqual(['ship', 'shipit']);
    expect(filterEmoji('shipi')[0]).toMatchObject({ name: 'shipit', emoji: ':shipit:' });
    expect(filterEmoji('shipi')[0].img).toBeTruthy();
    expect(filterEmoji('thumbsu')[0].emoji).toBe('👍');
    const t = emojiTrigger('nice :ta', 8)!;
    expect(acceptEmoji('nice :ta', t, '🎉')).toEqual({ text: 'nice 🎉 ', caret: 8 });
  });
});
