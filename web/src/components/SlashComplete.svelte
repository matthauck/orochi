<script lang="ts">
  // `/skill` autocomplete popup for a textarea: it listens to the textarea itself (keys, caret,
  // focus), so the host only passes the element, the text binding and a loader. While the popup is
  // open it takes ↑/↓/Tab/Enter/Esc (stopping Esc so the host's own Esc handling does not run);
  // otherwise it does nothing. Rendered inside a `position: relative` wrapper; opens above it, or
  // with `placement="auto"` below the textarea (above when the viewport has no room below), as a
  // fixed box sized to the room so a dialog's `overflow: hidden` or the viewport never cuts it off.
  import { untrack } from 'svelte';
  import { acceptSlash, filterSlash, moveSelection, slashPlacement, slashTrigger, type SlashPlacement } from '../lib/slash';
  import type { Completions } from '../lib/types';

  let {
    el,
    value = $bindable(''),
    load,
    onaccept,
    label = 'Skills and commands',
    placement = 'above',
  }: {
    el: HTMLTextAreaElement | undefined;
    value: string;
    /** Fetches the names (cached by the caller); called when a `/word` is being typed. */
    load: () => Promise<Completions | null>;
    /** After an accepted item was written into `value` (e.g. to resize the textarea). */
    onaccept?: () => void;
    label?: string;
    /** `above` (the composer at the bottom of the pane), or `auto`: below if it fits, else above. */
    placement?: 'above' | 'auto';
  } = $props();

  const uid = `slash-${Math.random().toString(36).slice(2, 8)}`;
  let focused = $state(false);
  let caret = $state(0);
  let completions: Completions | null = $state(null);
  let sel = $state(0);
  let dismissed: number | null = $state(null);
  const trigger = $derived(focused ? slashTrigger(value, caret) : null);
  const items = $derived(trigger && dismissed !== trigger.start ? filterSlash(completions, trigger.query) : []);
  const popupOpen = $derived(items.length > 0);

  $effect(() => {
    if (!trigger) {
      dismissed = null;
      return;
    }
    void untrack(load).then((c) => {
      if (c) completions = c;
    });
  });
  $effect(() => {
    void trigger?.query;
    sel = 0;
  });
  $effect(() => {
    void sel;
    void popupOpen;
    queueMicrotask(() => document.getElementById(`${uid}-opt-${sel}`)?.scrollIntoView({ block: 'nearest' }));
  });

  // `auto`: follow the textarea while open (resize, scroll, the textarea growing).
  let place: SlashPlacement | null = $state(null);
  $effect(() => {
    if (placement !== 'auto' || !popupOpen || !el) {
      place = null;
      return;
    }
    const n = el;
    const update = () => {
      const r = n.getBoundingClientRect();
      place = slashPlacement(r, window.innerHeight);
    };
    update();
    const ro = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(update);
    ro?.observe(n);
    window.addEventListener('resize', update);
    window.addEventListener('scroll', update, true);
    return () => {
      ro?.disconnect();
      window.removeEventListener('resize', update);
      window.removeEventListener('scroll', update, true);
    };
  });
  function styleOf(p: SlashPlacement | null): string | undefined {
    if (!p) return undefined;
    const v = p.side === 'below' ? `top: ${p.top}px; bottom: auto;` : `bottom: ${p.bottom}px; top: auto;`;
    return `position: fixed; left: ${p.left}px; width: ${p.width}px; right: auto; max-height: ${p.maxHeight}px; ${v}`;
  }
  const placeStyle = $derived(styleOf(place));

  function syncCaret() {
    caret = el?.selectionStart ?? 0;
  }
  function accept(i: number) {
    const it = items[i];
    if (!trigger || !it) return;
    const r = acceptSlash(value, trigger, it.name);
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
      // Closes the popup only; the box keeps focus.
      e.preventDefault();
      e.stopPropagation();
      dismissed = trigger?.start ?? null;
    }
  }

  // Native listeners on the textarea run before the host's (delegated) handlers, so stopPropagation
  // above keeps them from seeing the popup's keys.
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
  // ARIA on the textarea (combobox pattern).
  $effect(() => {
    const n = el;
    if (!n) return;
    n.setAttribute('role', 'combobox');
    n.setAttribute('aria-autocomplete', 'list');
    n.setAttribute('aria-controls', `${uid}-list`);
    n.setAttribute('aria-expanded', String(popupOpen));
    if (popupOpen) n.setAttribute('aria-activedescendant', `${uid}-opt-${sel}`);
    else n.removeAttribute('aria-activedescendant');
  });
</script>

{#if popupOpen}
  <ul class="slash" id={`${uid}-list`} role="listbox" aria-label={label} style={placeStyle} data-side={place?.side ?? 'above'}>
    {#each items as it, i (it.kind + it.name)}
      <!-- svelte-ignore a11y_click_events_have_key_events -->
      <li id={`${uid}-opt-${i}`} role="option" aria-selected={i === sel} class:sel={i === sel}
        onmousedown={(e) => e.preventDefault()} onclick={() => accept(i)} onmousemove={() => (sel = i)}>
        <span class="nm">/{#each [...it.name] as ch, ci}{#if it.indices.includes(ci)}<b>{ch}</b>{:else}{ch}{/if}{/each}</span>
        <span class="kind">{it.kind}</span>
        {#if it.description}<span class="desc">{it.description}</span>{/if}
      </li>
    {/each}
    <li class="foot" aria-hidden="true"><kbd>↑</kbd><kbd>↓</kbd> move <kbd>tab</kbd> insert <kbd>esc</kbd> close</li>
  </ul>
{/if}

<style>
  .slash {
    position: absolute; left: 0; right: 0; bottom: calc(100% + 6px); z-index: 60; box-sizing: border-box;
    margin: 0; padding: 4px; list-style: none; max-height: 320px; overflow-y: auto;
    background: var(--bg-elev); border: 1px solid var(--border); border-radius: var(--r-lg);
    box-shadow: 0 10px 30px -12px var(--shadow), 0 2px 6px color-mix(in srgb, black 10%, transparent);
  }
  .slash li { display: flex; align-items: baseline; gap: var(--sp-2); padding: 5px 10px; border-radius: var(--r); cursor: pointer; min-width: 0; }
  .slash li.sel { background: color-mix(in srgb, var(--accent) 16%, transparent); }
  .nm { font-family: var(--mono, ui-monospace, monospace); font-size: var(--fs-sm); flex: none; }
  .nm b { color: var(--accent); font-weight: 700; }
  .kind { font-size: 10px; text-transform: uppercase; letter-spacing: 0.04em; color: var(--fg-faint); flex: none; }
  .desc { color: var(--fg-dim); font-size: var(--fs-xs); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; min-width: 0; }
  .slash .foot { cursor: default; color: var(--fg-faint); font-size: var(--fs-xs); gap: 4px; padding-top: 6px; border-top: 1px solid var(--border); margin-top: 2px; }
  .foot kbd { font-size: 10px; padding: 0 4px; }
</style>
