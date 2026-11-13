<script lang="ts">
  // A non-image attachment in the transcript: a chip with the file's name and size. Clicking
  // fetches the bytes with the auth header (the token stays out of URLs) and opens PDFs / plain
  // text in a new tab; everything else is saved, so uploaded HTML/SVG never runs in our origin.
  import { api, errMsg, toast } from '../lib/app.svelte';
  import { ApiError } from '../lib/api';
  import { fileBadge, formatBytes, opensInBrowser } from '../lib/attachments';
  import type { AttachmentRef } from '../lib/types';

  let { taskId, att }: { taskId: string; att: AttachmentRef } = $props();
  let busy = $state(false);
  /** The daemon no longer has the file (removed after the task was archived for a while). */
  let gone = $state(false);
  const label = $derived(att.name || 'attachment');
  const opens = $derived(opensInBrowser(att.media_type));

  async function open() {
    if (busy || gone) return;
    busy = true;
    // Opened synchronously so popup blockers allow it; filled once the bytes are here.
    const win = opens ? window.open('', '_blank') : null;
    try {
      const blob = await api.fetchAttachment(taskId, att.id);
      const url = URL.createObjectURL(blob);
      if (win) {
        win.location.href = url;
      } else {
        const a = document.createElement('a');
        a.href = url;
        a.download = label;
        a.click();
      }
      setTimeout(() => URL.revokeObjectURL(url), 60_000);
    } catch (e) {
      win?.close();
      if (e instanceof ApiError && e.status === 404) gone = true;
      else toast(errMsg(e), 'error');
    } finally {
      busy = false;
    }
  }
</script>

<button type="button" class="file" class:busy class:gone onclick={open} disabled={gone} title={gone ? `${label} is no longer stored (attachments are removed some time after a task is archived)` : `${opens ? 'Open' : 'Download'} ${label} (${att.media_type}, ${formatBytes(att.size)})`}>
  <span class="badge" aria-hidden="true">{fileBadge(att.name, att.media_type)}</span>
  <span class="meta"><span class="name">{label}</span><span class="size">{gone ? 'no longer available' : formatBytes(att.size)}</span></span>
</button>

<style>
  .file { display: inline-flex; align-items: center; gap: 8px; max-width: 260px; height: 44px; padding: 0 10px 0 6px; border-radius: var(--r); border: 1px solid var(--border); background: var(--bg-sunk); color: var(--fg); cursor: pointer; vertical-align: top; text-align: left; font: inherit; }
  .file:hover { border-color: var(--accent); }
  .file.gone { cursor: default; opacity: 0.6; }
  .file.gone:hover { border-color: var(--border); }
  .file.busy { opacity: 0.6; cursor: progress; }
  .badge { flex: none; min-width: 32px; height: 30px; padding: 0 4px; display: grid; place-items: center; border-radius: calc(var(--r) - 2px); background: color-mix(in srgb, var(--accent) 14%, var(--bg-elev)); color: var(--accent); font-size: 10px; font-weight: 600; letter-spacing: 0.03em; }
  .meta { display: flex; flex-direction: column; min-width: 0; line-height: 1.25; }
  .name { font-size: var(--fs-sm); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .size { font-size: var(--fs-xs); color: var(--fg-faint); }
</style>
