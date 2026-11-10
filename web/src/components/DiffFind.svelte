<script lang="ts">
  import { tick } from 'svelte';
  import { closeFind, diffNav } from '../lib/app.svelte';
  import { findLabel } from '../lib/difffind';

  let { onStep }: { onStep: (dir: 1 | -1) => void } = $props();
  let input: HTMLInputElement | undefined = $state();
  // The input is uncontrolled: typing only publishes the string (the host debounces the search).
  const initial = diffNav.find.query;

  // Every ctrl-f / `/` bumps focusTick: focus the box and select its text.
  $effect(() => {
    diffNav.find.focusTick;
    void tick().then(() => {
      input?.focus();
      input?.select();
    });
  });

  const toggleRegex = () => (diffNav.find.regex = !diffNav.find.regex);

  function onkeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.preventDefault();
      closeFind();
    } else if (e.key === 'Enter') {
      e.preventDefault();
      onStep(e.shiftKey ? -1 : 1);
      // Hand the keys back to the diff: n / N / enter keep stepping, esc closes.
      input?.blur();
    } else if (e.altKey && e.code === 'KeyR') {
      e.preventDefault();
      toggleRegex();
    } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f') {
      e.preventDefault();
      input?.select();
    }
  }
</script>

<div class="find" role="search">
  <input bind:this={input} type="text" value={initial} oninput={(e) => (diffNav.find.query = e.currentTarget.value)} class:bad={diffNav.find.regex && diffNav.find.error} {onkeydown} placeholder="Find in changes" spellcheck="false" autocomplete="off" aria-label="Find in changes" />
  <span class="cnt dim" aria-live="polite">{findLabel(diffNav.find.query, diffNav.find.index, diffNav.find.count, { capped: diffNav.find.capped, error: diffNav.find.regex && diffNav.find.error })}</span>
  <button class="ghost rx mono" class:on={diffNav.find.regex} onclick={toggleRegex} aria-pressed={diffNav.find.regex} aria-label="Regular expression" title="Regular expression (alt-r)">.*</button>
  <button class="ghost" onclick={() => onStep(-1)} disabled={diffNav.find.count === 0} aria-label="Previous match" title="Previous match (shift-enter, N)">↑</button>
  <button class="ghost" onclick={() => onStep(1)} disabled={diffNav.find.count === 0} aria-label="Next match" title="Next match (enter, n)">↓</button>
  <button class="ghost" onclick={closeFind} aria-label="Close find" title="Close (esc)">✕</button>
</div>

<style>
  .find { display: flex; align-items: center; gap: 6px; padding: 0 12px; height: 40px; box-sizing: border-box; background: var(--bg-elev); border-bottom: 1px solid var(--border); position: sticky; top: var(--pr-sticky, 0px); z-index: 20; }
  input { flex: 0 1 280px; min-width: 120px; }
  .cnt { font-size: var(--fs-xs); min-width: 64px; }
  .dim { color: var(--fg-faint); }
  button { padding: 0 8px; }
  input.bad { border-color: var(--err); outline-color: var(--err); }
  .rx.on { background: var(--find-bg); color: var(--fg); }
</style>
