<script lang="ts">
  import { bindings, REGISTRY } from '../lib/commands';
  import { formatKeys } from '../lib/keymap';
  import { ui } from '../lib/app.svelte';

  // Group bindings by command category, straight from the registry.
  const groups = $derived.by(() => {
    const byCat = new Map<string, Array<{ title: string; keys: string[]; scope?: string }>>();
    const byCmd = new Map<string, string[]>();
    const scopeOf = new Map<string, string | undefined>();
    for (const b of bindings) {
      byCmd.set(b.command, [...(byCmd.get(b.command) ?? []), formatKeys(b.keys)]);
      if (!scopeOf.has(b.command)) scopeOf.set(b.command, b.scope);
    }
    for (const [id, keys] of byCmd) {
      const c = REGISTRY.get(id);
      if (!c) continue;
      const title = c.hidden && id !== 'palette.open' ? hiddenTitle(id, c.title) : c.title;
      const arr = byCat.get(c.category) ?? [];
      arr.push({ title, keys, scope: scopeOf.get(id) });
      byCat.set(c.category, arr);
    }
    return [...byCat.entries()];
  });
  function hiddenTitle(_id: string, t: string) { return t; }
</script>

<div class="overlay" role="presentation" onmousedown={(e) => { if (e.target === e.currentTarget) ui.help = false; }}>
  <div class="modal help" role="dialog" aria-label="Keybindings">
    <div class="hd"><strong>Keybindings</strong><span class="dim">from the command registry · <kbd>?</kbd> or <kbd>esc</kbd> to close</span></div>
    <div class="body">
      {#each groups as [cat, rows]}
        <section>
          <h4>{cat}</h4>
          {#each rows as r}
            <div class="r"><span>{r.title}{#if r.scope}<em class="sc"> · {r.scope}</em>{/if}</span><span class="ks">{#each r.keys as k}<kbd>{k}</kbd>{/each}</span></div>
          {/each}
        </section>
      {/each}
      <section>
        <h4>Interrupt the agent</h4>
        <div class="r"><span>Outside text fields, twice within 0.5s</span><span class="ks"><kbd>esc esc</kbd></span></div>
        <div class="r"><span>Outside text fields (copy still works with a selection; cmd-c never interrupts)</span><span class="ks"><kbd>⌃c</kbd></span></div>
        <div class="r"><span>Queued messages come back into the message box</span><span class="ks"></span></div>
      </section>
      <section>
        <h4>Text fields</h4>
        <div class="r"><span>Send message (while the agent runs: queued for its next turn)</span><span class="ks"><kbd>enter</kbd></span></div>
        <div class="r"><span>Steer now: send immediately while the agent runs</span><span class="ks"><kbd>⌘enter</kbd><kbd>⌃enter</kbd></span></div>
        <div class="r"><span>Skills and commands: type <code>/</code>, then move, insert, close</span><span class="ks"><kbd>↑</kbd><kbd>↓</kbd><kbd>tab</kbd><kbd>esc</kbd></span></div>
        <div class="r"><span>Newline</span><span class="ks"><kbd>shift enter</kbd></span></div>
        <div class="r"><span>Leave field (while the agent runs: interrupt first)</span><span class="ks"><kbd>esc</kbd></span></div>
        <div class="r"><span>Interrupt (message box, agent running)</span><span class="ks"><kbd>esc</kbd><kbd>⌃c</kbd></span></div>
        <div class="r"><span>Take back the latest queued message (empty box)</span><span class="ks"><kbd>↑</kbd></span></div>
        <div class="r"><span>Send comment now (comment editor)</span><span class="ks"><kbd>enter</kbd></span></div>
        <div class="r"><span>Add comment to batch instead</span><span class="ks"><kbd>⌃enter</kbd></span></div>
        <div class="r"><span>Cancel comment editor</span><span class="ks"><kbd>esc</kbd></span></div>
        <div class="r"><span>Palette prefixes</span><span class="ks"><kbd>&gt;</kbd><kbd>#</kbd><kbd>@</kbd><kbd>/</kbd></span></div>
      </section>
    </div>
  </div>
</div>

<style>
  .help { width: min(820px, 100%); }
  .hd { padding: 10px 14px; border-bottom: 1px solid var(--border); display: flex; gap: 12px; align-items: baseline; }
  .dim { color: var(--fg-faint); font-size: var(--fs-sm); }
  .body { overflow-y: auto; padding: 8px 14px 14px; columns: 2 300px; column-gap: 28px; }
  section { break-inside: avoid; margin-bottom: 12px; }
  h4 { margin: 8px 0 4px; font-size: var(--fs-xs); text-transform: uppercase; letter-spacing: 0.07em; color: var(--fg-faint); }
  .r { display: flex; justify-content: space-between; gap: 10px; padding: 2px 0; }
  .sc { color: var(--fg-faint); font-size: var(--fs-xs); font-style: normal; }
  .ks { display: flex; gap: 4px; flex-wrap: wrap; justify-content: flex-end; }
</style>
