<script lang="ts">
  import { cycleTheme, themeState, themeTooltip } from '../lib/themestate.svelte';
  const tip = $derived(themeTooltip());
</script>

<button class="ghost theme" onclick={cycleTheme} title={tip} aria-label={tip} data-pref={themeState.pref}>
  <svg viewBox="0 0 16 16" aria-hidden="true">
    {#if themeState.pref === 'light'}
      <circle cx="8" cy="8" r="2.8" /><path d="M8 1.8v1.5M8 12.7v1.5M1.8 8h1.5M12.7 8h1.5M3.6 3.6l1 1M11.4 11.4l1 1M3.6 12.4l1-1M11.4 4.6l1-1" />
    {:else if themeState.pref === 'dark'}
      <path d="M13.2 9.6A5.4 5.4 0 0 1 6.4 2.8a5.4 5.4 0 1 0 6.8 6.8z" />
    {:else}
      <rect x="2" y="3" width="12" height="8" rx="1.6" /><path d="M5.5 13.5h5M8 11v2.5" />
    {/if}
  </svg>
</button>

<style>
  .theme { padding: 4px 6px; color: var(--fg-dim); display: inline-grid; place-items: center; }
  .theme svg { width: 16px; height: 16px; fill: none; stroke: currentColor; stroke-width: 1.4; stroke-linecap: round; stroke-linejoin: round; }
  .theme:hover { color: var(--fg-title); }
</style>
