<script lang="ts">
  // Slack-style `:emoji` autocomplete for a textarea (see SlashComplete, which it mirrors): typing
  // `:` and two letters lists matching emoji; ↑/↓ move, Tab/Enter insert the emoji, Esc closes.
  // Listens to the textarea itself and only takes keys while open. Opens above its wrapper.
  import { acceptEmoji, emojiTrigger, filterEmoji } from '../lib/emoji';
  import { moveSelection } from '../lib/slash';

  let {
    el,
    value = $bindable(''),
    onaccept,
  }: {
    el: HTMLTextAreaElement | undefined;
    value: string;
    onaccept?: () => void;
  } = $props();

  const uid = `emoji-${Math.random().toString(36).slice(2, 8)}`;
  let focused = $state(false);
  let caret = $state(0);
  let sel = $state(0);
  let dismissed: number | null = $state(null);
  const trigger = $derived(focused ? emojiTrigger(value, caret) : null);
  const items = $derived(trigger && dismissed !== trigger.start ? filterEmoji(trigger.query) : []);
  const popupOpen = $derived(items.length > 0);

  $effect(() => {
    if (!trigger) dismissed = null;
  });
  $effect(() => {
    void trigger?.query;
    sel = 0;
  });

  function syncCaret() {
    caret = el?.selectionStart ?? 0;
  }
  function accept(i: number) {
    const it = items[i];
    if (!trigger || !it) return;
    const r = acceptEmoji(value, trigger, it.emoji);
    value = r.text;
    caret = r.caret;
    queueMicrotask(() => {
      onaccept?.();
      el?.focus();
      el?.setSelectionRange(r.caret, r.caret);
    });
  }
  function onKey(e: KeyboardEvent) {
    if (!popupOpen || e.isComposing) return;
    const plain = !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      e.stopPropagation();
      sel = moveSelection(sel, e.key === 'ArrowDown' ? 1 : -1, items.length);
    } else if ((e.key === 'Tab' || e.key === 'Enter') && plain) {
      e.preventDefault();
      e.stopPropagation();
      accept(sel);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      dismissed = trigger?.start ?? null;
    }
  }

  $effect(() => {
    const n = el;
    if (!n) return;
    const onKeyUp = (e: KeyboardEvent) => {
      if (!popupOpen || (e.key !== 'ArrowUp' && e.key !== 'ArrowDown')) syncCaret();
    };
    const onFocus = () => {
      focused = true;
      syncCaret();
    };
    // Deferred: removing a focused textarea fires blur while Svelte tears the component down, and a state
    // write there throws state_unsafe_mutation.
    const onBlur = () => queueMicrotask(() => { if (document.activeElement !== n) focused = false; });
    n.addEventListener('keydown', onKey);
    n.addEventListener('keyup', onKeyUp);
    n.addEventListener('input', syncCaret);
    n.addEventListener('click', syncCaret);
    n.addEventListener('focus', onFocus);
    n.addEventListener('blur', onBlur);
    if (document.activeElement === n) onFocus();
    return () => {
      n.removeEventListener('keydown', onKey);
      n.removeEventListener('keyup', onKeyUp);
      n.removeEventListener('input', syncCaret);
      n.removeEventListener('click', syncCaret);
      n.removeEventListener('focus', onFocus);
      n.removeEventListener('blur', onBlur);
    };
  });
</script>

{#if popupOpen}
  <ul class="emoji" id={`${uid}-list`} role="listbox" aria-label="Emoji">
    {#each items as it, i (it.name)}
      <!-- svelte-ignore a11y_click_events_have_key_events -->
      <li id={`${uid}-opt-${i}`} role="option" aria-selected={i === sel} class:sel={i === sel}
        onmousedown={(e) => e.preventDefault()} onclick={() => accept(i)} onmousemove={() => (sel = i)}>
        <span class="glyph" aria-hidden="true">{#if it.img}<img class="emoji-img" src={it.img} alt="" />{:else}{it.emoji}{/if}</span>
        <span class="nm">:{#each [...it.name] as ch, ci}{#if it.indices.includes(ci)}<b>{ch}</b>{:else}{ch}{/if}{/each}:</span>
      </li>
    {/each}
    <li class="foot" aria-hidden="true"><kbd>↑</kbd><kbd>↓</kbd> move <kbd>tab</kbd> insert <kbd>esc</kbd> close</li>
  </ul>
{/if}

<style>
  .emoji {
    position: absolute; left: 0; right: 0; bottom: calc(100% + 6px); z-index: 60; box-sizing: border-box;
    margin: 0; padding: 4px; list-style: none; max-height: 320px; overflow-y: auto;
    background: var(--bg-elev); border: 1px solid var(--border); border-radius: var(--r-lg);
    box-shadow: 0 10px 30px -12px var(--shadow), 0 2px 6px color-mix(in srgb, black 10%, transparent);
  }
  .emoji li { display: flex; align-items: center; gap: var(--sp-2); padding: 4px 10px; border-radius: var(--r); cursor: pointer; }
  .emoji li.sel { background: color-mix(in srgb, var(--accent) 16%, transparent); }
  .glyph { font-size: 18px; width: 1.4em; text-align: center; flex: none; }
  .nm { font-family: var(--mono, ui-monospace, monospace); font-size: var(--fs-sm); }
  .nm b { color: var(--accent); font-weight: 700; }
  .emoji .foot { cursor: default; color: var(--fg-faint); font-size: var(--fs-xs); gap: 4px; padding-top: 6px; border-top: 1px solid var(--border); margin-top: 2px; }
  .foot kbd { font-size: 10px; padding: 0 4px; }
</style>
