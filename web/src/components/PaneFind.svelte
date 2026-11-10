<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { paneFindCtl } from '../lib/app.svelte';
  import { createDomFindHost, paneScroller } from '../lib/domfindhost.svelte';
  import DiffFind from './DiffFind.svelte';

  // The find bar for panes whose content is all in the DOM (task transcript, PR overview, Rules, Repos).
  // Same bar, keys and highlights as the diff find; it floats over the top-right of the pane's scroll area.
  const host = createDomFindHost();
  paneFindCtl.step = host.step;
  onDestroy(() => {
    if (paneFindCtl.step === host.step) paneFindCtl.step = undefined;
  });

  let top = $state(0);
  let right = $state(8);
  function place() {
    const el = paneScroller();
    if (!el) return;
    const r = el.getBoundingClientRect();
    // Leave the scrollbar visible; clamp into the window.
    const t = Math.max(0, Math.round(r.top) + 6);
    const rt = Math.max(8, Math.round(window.innerWidth - r.right) + 16);
    if (t !== top) top = t;
    if (rt !== right) right = rt;
  }
  onMount(() => {
    place();
    // The pane can swap its content (loading -> loaded) and resize (list drag): re-measure cheaply.
    const timer = setInterval(place, 400);
    window.addEventListener('resize', place);
    return () => {
      clearInterval(timer);
      window.removeEventListener('resize', place);
    };
  });
</script>

<div class="anchor" style:--find-top="{top}px" style:--find-right="{right}px">
  <DiffFind onStep={host.step} floating label="Find in page" />
</div>

<style>
  .anchor { display: contents; }
</style>
