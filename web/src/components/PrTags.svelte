<script lang="ts">
  import type { PersonTag } from '../lib/types';
  let { tags = [] }: { tags?: PersonTag[] } = $props();
</script>

{#each tags as t}<span class="tag t-{t}">{t}</span>{/each}

<style>
  .tag { font-size: var(--fs-xs); border-radius: 8px; padding: 0 6px; border: 1px solid var(--border-strong); color: var(--fg-dim); }
  .t-watch { color: var(--accent); border-color: var(--accent); }
  .t-priority { color: var(--warn); border-color: var(--warn); }
  .t-mute { color: var(--fg-faint); text-decoration: line-through; }
</style>
