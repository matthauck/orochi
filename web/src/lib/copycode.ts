// The copy button on fenced code blocks. `renderMarkdown` output is inserted as an HTML string, so the
// buttons have no handlers of their own: one listener on the document serves them all.
import { copyText } from './clipboard';

const COPY = 'Copy code';
const COPIED_MS = 1500;

/** Goes right after the `<pre>` inside a `.codeblock`. Holds no text, so find-in-page and selections skip it. */
export const COPY_CODE_BUTTON =
  `<button type="button" class="copycode" title="${COPY}" aria-label="${COPY}">` +
  '<svg class="i-copy" viewBox="0 0 16 16" aria-hidden="true"><rect x="5.5" y="5.5" width="8" height="8" rx="1.5"/><path d="M10.5 5.5V3.8c0-.7-.6-1.3-1.3-1.3H3.8c-.7 0-1.3.6-1.3 1.3v5.4c0 .7.6 1.3 1.3 1.3h1.7"/></svg>' +
  '<svg class="i-done" viewBox="0 0 16 16" aria-hidden="true"><path d="M3.5 8.5 6.5 11.5 12.5 4.5"/></svg>' +
  '</button>';

/** Handle clicks on every copy button under `root`; returns a function that stops it. */
export function installCopyCode(onError: () => void, root: Document | HTMLElement = document): () => void {
  const timers = new WeakMap<Element, ReturnType<typeof setTimeout>>();
  const label = (b: Element, text: string) => {
    b.setAttribute('title', text);
    b.setAttribute('aria-label', text);
  };
  const onClick = async (e: Event) => {
    const btn = e.target instanceof Element ? e.target.closest('.copycode') : null;
    const code = btn?.parentElement?.querySelector('pre');
    if (!btn || !code) return;
    try {
      // Without the final newline, so pasting a command into a terminal does not run it.
      await copyText((code.textContent ?? '').replace(/\n$/, ''));
    } catch {
      onError();
      return;
    }
    btn.classList.add('copied');
    label(btn, 'Copied');
    clearTimeout(timers.get(btn));
    timers.set(btn, setTimeout(() => {
      btn.classList.remove('copied');
      label(btn, COPY);
    }, COPIED_MS));
  };
  root.addEventListener('click', onClick);
  return () => root.removeEventListener('click', onClick);
}
