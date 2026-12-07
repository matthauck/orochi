<script lang="ts">
  // An attached image at full size over the page. Esc, a click anywhere outside the image or the close button
  // dismisses it; "Open in new tab" keeps the old behaviour (zoom, save) one click away.
  import { onMount } from 'svelte';
  import { ui } from '../lib/app.svelte';

  let closeBtn: HTMLButtonElement | undefined = $state();
  onMount(() => closeBtn?.focus());

  const close = () => (ui.imageView = null);

  function onKey(e: KeyboardEvent) {
    if (!ui.imageView) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      close();
    } else if (!e.metaKey && !e.ctrlKey && e.key !== 'Tab' && e.key !== 'Enter' && e.key !== ' ') {
      // Single-key shortcuts must not act on the page behind the image.
      e.stopPropagation();
    }
  }
</script>

<svelte:window onkeydowncapture={onKey} />

{#if ui.imageView}
  <div class="overlay viewer" role="presentation" onclick={(e) => { if (e.target === e.currentTarget) close(); }}>
    <div class="bar" role="presentation">
      {#if ui.imageView.name}<span class="name" title={ui.imageView.name}>{ui.imageView.name}</span>{/if}
      <a class="ghost" href={ui.imageView.src} target="_blank" rel="noopener">Open in new tab</a>
      <button type="button" class="ghost" bind:this={closeBtn} onclick={close} aria-label="Close image">Close <kbd>esc</kbd></button>
    </div>
    <div class="stage" role="dialog" aria-modal="true" aria-label={ui.imageView.alt}>
      <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
      <img src={ui.imageView.src} alt={ui.imageView.alt} onclick={close} />
    </div>
  </div>
{/if}

<style>
  .viewer { flex-direction: column; align-items: center; justify-content: center; gap: var(--sp-2); padding: 12px; cursor: zoom-out; }
  .bar { display: flex; align-items: center; gap: var(--sp-2); max-width: 100%; cursor: default; }
  .name { color: var(--fg-title); font-size: var(--fs-sm); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .bar a { font-size: var(--fs-sm); color: var(--fg-title); }
  .stage { display: contents; }
  img {
    max-width: 100%; max-height: calc(100dvh - 72px); object-fit: contain; display: block;
    border-radius: var(--r); box-shadow: 0 8px 32px rgba(0, 0, 0, 0.45); background: var(--bg-sunk);
  }
</style>
