import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { copyText } from './clipboard';
import { installCopyCode } from './copycode';
import { renderMarkdown } from './format';

vi.mock('./clipboard', () => ({ copyText: vi.fn() }));

describe('copy button on code blocks', () => {
  const onError = vi.fn();
  let stop: () => void;
  beforeEach(() => {
    vi.useFakeTimers();
    vi.mocked(copyText).mockReset().mockResolvedValue(undefined);
    onError.mockReset();
    stop = installCopyCode(onError);
  });
  afterEach(() => {
    stop();
    vi.useRealTimers();
    document.body.innerHTML = '';
  });
  const click = async (i: number) => {
    const b = document.querySelectorAll('.copycode')[i];
    // The icon is what the pointer hits.
    b.querySelector('svg')!.dispatchEvent(new MouseEvent('click', { bubbles: true }));
    await vi.advanceTimersByTimeAsync(0);
    return b;
  };

  it('copies its own block, unescaped and without the final newline', async () => {
    document.body.innerHTML = renderMarkdown('```\nfirst\n```\n```sh\na <b> && c\n  d\n```');
    const b = await click(1);
    expect(copyText).toHaveBeenCalledExactlyOnceWith('a <b> && c\n  d');
    expect(b.classList.contains('copied')).toBe(true);
    expect(b.getAttribute('aria-label')).toBe('Copied');
    await vi.advanceTimersByTimeAsync(1500);
    expect(b.classList.contains('copied')).toBe(false);
    expect(b.getAttribute('aria-label')).toBe('Copy code');
  });

  it('reports a failed copy and does not claim success', async () => {
    vi.mocked(copyText).mockRejectedValue(new Error('no'));
    document.body.innerHTML = renderMarkdown('```\nx\n```');
    const b = await click(0);
    expect(onError).toHaveBeenCalledOnce();
    expect(b.classList.contains('copied')).toBe(false);
  });
});
