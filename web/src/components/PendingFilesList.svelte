<script lang="ts">
  // Thumbnails and chips of the files waiting in a message box, and why one was refused.
  import { ui } from '../lib/app.svelte';
  import { fileBadge, formatBytes } from '../lib/attachments';
  import type { PendingFiles } from '../lib/pendingFiles.svelte';

  /** `hidden`: attachment ids not to show (already on a message in the transcript). */
  let { files, hidden = null, disabled = false }: { files: PendingFiles; hidden?: ReadonlySet<string> | null; disabled?: boolean } = $props();
  const shown = $derived(hidden ? files.items.filter((p) => !p.ref || !hidden.has(p.ref.id)) : files.items);
</script>

{#if shown.length}
  <ul class="thumbs" aria-label="Attached files">
    {#each shown as p (p.key)}
      {#if p.url}
        <li class="thumb" class:uploaded={!!p.ref}>
          <button type="button" class="view" onclick={() => p.url && (ui.imageView = { src: p.url, alt: p.file.name || 'Pasted image', name: p.file.name || undefined })} title="View full size"><img src={p.url} alt={p.file.name || 'Pasted image'} /></button>
          <button type="button" class="rm" onclick={() => files.remove([p.key])} {disabled} aria-label={`Remove ${p.file.name || 'image'}`} title="Remove">x</button>
        </li>
      {:else}
        <li class="thumb fileChip" class:uploaded={!!p.ref} title={`${p.file.name} (${p.file.type || 'unknown type'}, ${formatBytes(p.file.size)}). The agent reads it from disk.`}>
          <span class="badge" aria-hidden="true">{fileBadge(p.file.name, p.file.type)}</span>
          <span class="fmeta"><span class="fname">{p.file.name || 'file'}</span><span class="fsize">{formatBytes(p.file.size)}</span></span>
          <button type="button" class="rm" onclick={() => files.remove([p.key])} {disabled} aria-label={`Remove ${p.file.name || 'file'}`} title="Remove">x</button>
        </li>
      {/if}
    {/each}
  </ul>
{/if}
{#if files.error}<div class="attachErr" role="alert">{files.error}</div>{/if}

<style>
  .thumbs { display: flex; flex-wrap: wrap; gap: 8px; margin: 0; padding: 10px 12px 0; list-style: none; }
  .thumb { position: relative; width: 64px; height: 64px; border-radius: var(--r); border: 1px solid var(--border); background: var(--bg-sunk); }
  .thumb .view { display: block; width: 100%; height: 100%; padding: 0; border: 0; border-radius: inherit; background: none; cursor: zoom-in; }
  .thumb img { width: 100%; height: 100%; object-fit: cover; border-radius: inherit; display: block; }
  .thumb .rm { position: absolute; top: -6px; right: -6px; width: 18px; height: 18px; padding: 0; line-height: 1; font-size: 11px; border-radius: 50%; border: 1px solid var(--border); background: var(--bg-elev); color: var(--fg-dim); cursor: pointer; }
  .thumb .rm:hover:not(:disabled) { color: var(--err); border-color: var(--err); }
  .thumb .rm:disabled { opacity: 0.5; cursor: default; }
  .fileChip { width: auto; max-width: 220px; display: flex; align-items: center; gap: 8px; padding: 0 12px 0 6px; }
  .fileChip .badge { flex: none; min-width: 32px; height: 30px; padding: 0 4px; display: grid; place-items: center; border-radius: calc(var(--r) - 2px); background: color-mix(in srgb, var(--accent) 14%, var(--bg-elev)); color: var(--accent); font-size: 10px; font-weight: 600; letter-spacing: 0.03em; }
  .fmeta { display: flex; flex-direction: column; min-width: 0; line-height: 1.25; }
  .fname { font-size: var(--fs-sm); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .fsize { font-size: var(--fs-xs); color: var(--fg-faint); }
  .attachErr { margin: 8px 12px 0; padding: 4px 8px; font-size: var(--fs-xs); color: var(--err); background: var(--err-soft); border-radius: var(--r); }
  @media (max-width: 800px) {
    .thumb .rm { width: 28px; height: 28px; top: -10px; right: -10px; }
  }
</style>
