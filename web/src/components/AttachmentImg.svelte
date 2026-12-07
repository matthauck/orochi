<script lang="ts" module>
  // Blob URLs by `task/attachment`: the bytes are fetched once with the auth header (an <img src> cannot
  // send it, and the token must stay out of URLs). Kept for the life of the page; attachments are immutable.
  const urls = new Map<string, Promise<string>>();
</script>

<script lang="ts">
  import { api, ui } from '../lib/app.svelte';
  import { formatBytes } from '../lib/attachments';
  import type { AttachmentRef } from '../lib/types';

  let { taskId, att }: { taskId: string; att: AttachmentRef } = $props();
  let src = $state('');
  let failed = $state(false);

  $effect(() => {
    const key = `${taskId}/${att.id}`;
    let live = true;
    let p = urls.get(key);
    if (!p) {
      p = api.fetchAttachment(taskId, att.id).then((b) => URL.createObjectURL(b));
      urls.set(key, p);
      p.catch(() => urls.delete(key));
    }
    src = '';
    failed = false;
    p.then((u) => live && (src = u)).catch(() => live && (failed = true));
    return () => {
      live = false;
    };
  });
</script>

{#if src}
  <button type="button" class="att" onclick={() => (ui.imageView = { src, alt: att.name || 'Attached image', name: att.name })} title={`View full size (${att.media_type}, ${formatBytes(att.size)})`}>
    <img {src} alt={att.name || 'Attached image'} loading="lazy" />
  </button>
{:else}
  <span class="att ph" class:failed aria-label={failed ? 'Image failed to load' : 'Loading image'}>{failed ? 'image no longer available' : ''}</span>
{/if}

<style>
  .att { display: inline-block; padding: 0; cursor: zoom-in; width: 120px; height: 90px; border-radius: var(--r); border: 1px solid var(--border); background: var(--bg-sunk); overflow: hidden; vertical-align: top; }
  .att img { width: 100%; height: 100%; object-fit: cover; display: block; }
  .att:hover { border-color: var(--accent); }
  .ph { display: inline-grid; place-items: center; font-size: var(--fs-xs); color: var(--fg-faint); }
  .ph.failed { color: var(--err); }
</style>
