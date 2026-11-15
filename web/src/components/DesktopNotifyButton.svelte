<script lang="ts">
  import { desktop, desktopSupport, toast, toggleDesktopNotify } from '../lib/app.svelte';
  import { lastNotifyText } from '../lib/desktopNotify';

  const sup = $derived(desktopSupport());
  const on = $derived(desktop.enabled && sup.state === 'granted');
  const tip = $derived(
    on
      ? `Desktop notifications: On (all but the one about what orochi is showing you, while its window is in front). Click to turn off.\n${lastNotifyText(desktop.last)}\nCommand palette: "Send a test desktop notification".`
      : sup.state === 'default' || sup.state === 'granted'
        ? 'Desktop notifications: Enable'
        : `Desktop notifications unavailable. ${sup.note}`,
  );

  function click() {
    if (sup.state === 'unsupported' || sup.state === 'insecure' || sup.state === 'denied') toast(sup.note, 'error');
    else void toggleDesktopNotify();
  }
</script>

<button class="ghost bell" class:on class:off={sup.state === 'unsupported' || sup.state === 'insecure' || sup.state === 'denied'} onclick={click} title={tip} aria-label={tip} aria-pressed={on}>
  <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2.2a3.8 3.8 0 0 0-3.8 3.8v2.4L3 10.6v.9h10v-.9L11.8 8.4V6A3.8 3.8 0 0 0 8 2.2zM6.5 13a1.5 1.5 0 0 0 3 0" />{#if !on}<path class="slash" d="M2.5 2.5l11 11" />{/if}</svg>
</button>

<style>
  .bell { padding: 4px 6px; color: var(--fg-faint); display: inline-grid; place-items: center; }
  .bell svg { width: 16px; height: 16px; fill: none; stroke: currentColor; stroke-width: 1.4; stroke-linecap: round; stroke-linejoin: round; }
  .bell.on { color: var(--accent); }
  .bell.off { opacity: 0.6; }
  .bell:hover { color: var(--fg); }
</style>
