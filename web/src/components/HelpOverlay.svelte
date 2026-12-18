<script lang="ts">
  import { bindings, REGISTRY } from '../lib/commands';
  import { formatKeys, type Binding } from '../lib/keymap';
  import { ui } from '../lib/app.svelte';

  const SECTIONS = [
    { id: 'go', title: 'Go (g)', blurb: 'g goes somewhere: views and the top / bottom of the list.' },
    { id: 'space', title: 'Pick & act (space)', blurb: 'space opens pickers, and acts on the thing in front of you. Actions only show up (in the key hint popup) when they apply.' },
    { id: 'step', title: 'Prev/next ([ ])', blurb: '[ and ] step back and forward within the current view.' },
    { id: 'all', title: 'Everywhere', blurb: '' },
    { id: 'diff', title: 'Diff', blurb: 'On the Diff tab and a PR\'s Files changed tab: file tree (g f), line cursor. Find (ctrl-f) also works in the transcript, PR overview, Rules and Repos.' },
    { id: 'report', title: 'Report', blurb: 'On the Report tab, for the selected item. Keys that do not apply to an item (fix on a decision, say) do nothing on it; the hint line under the report lists the ones that do.' },
    { id: 'comments', title: 'Comments', blurb: 'On a focused comment card (diff or report).' },
  ] as const;

  function sectionOf(b: Binding): (typeof SECTIONS)[number]['id'] {
    const first = b.keys.trim().split(/\s+/);
    if (first.length > 1) {
      if (first[0] === 'g') return 'go';
      if (first[0] === 'space') return 'space';
      if (first[0] === '[' || first[0] === ']') return b.scope === 'diff' && b.command.startsWith('comment') ? 'comments' : 'step';
    }
    if (b.scope === 'comment') return 'comments';
    if (b.scope === 'report') return 'report';
    if (b.scope === 'diff' || b.scope === 'select' || b.scope === 'files' || b.scope === 'tree' || b.scope === 'find') return 'diff';
    return 'all';
  }

  // One row per command and section, straight from the binding table; commands without a binding do not appear.
  const groups = $derived.by(() => {
    const out = new Map<string, Map<string, { title: string; keys: string[]; scope?: string }>>();
    for (const b of bindings) {
      const c = REGISTRY.get(b.command);
      if (!c) continue;
      const sec = sectionOf(b);
      const m = out.get(sec) ?? new Map();
      const short = sec === 'go' || sec === 'space';
      const row = m.get(b.command) ?? { title: short ? (c.label ?? c.title) : c.title, keys: [], scope: b.scope };
      if (!row.keys.includes(formatKeys(b.keys))) row.keys.push(formatKeys(b.keys));
      m.set(b.command, row);
      out.set(sec, m);
    }
    return SECTIONS.map((s) => ({ ...s, rows: [...(out.get(s.id)?.values() ?? [])] })).filter((s) => s.rows.length > 0);
  });

  let body: HTMLElement | undefined = $state();
  // The help modal has no focused scroller, so the browser would not page it: PageUp / PageDown / Home / End scroll its body.
  function onKey(e: KeyboardEvent) {
    if (!body || e.metaKey || e.ctrlKey || e.altKey) return;
    if (e.key === 'PageDown') body.scrollBy({ top: body.clientHeight * 0.9 });
    else if (e.key === 'PageUp') body.scrollBy({ top: -body.clientHeight * 0.9 });
    else if (e.key === 'Home') body.scrollTo({ top: 0 });
    else if (e.key === 'End') body.scrollTo({ top: body.scrollHeight });
    else return;
    e.preventDefault();
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="overlay" role="presentation" onmousedown={(e) => { if (e.target === e.currentTarget) ui.help = false; }}>
  <div class="modal help" role="dialog" aria-label="Keybindings">
    <div class="hd"><strong>Keybindings</strong><span class="dim">from the command registry · <kbd>?</kbd> or <kbd>esc</kbd> to close</span></div>
    <div class="body" bind:this={body}>
      {#each groups as g}
        <section>
          <h4>{g.title}</h4>
          {#if g.blurb}<p class="blurb">{g.blurb}</p>{/if}
          {#each g.rows as r}
            <div class="r"><span>{r.title}{#if r.scope}<em class="sc"> · {r.scope}</em>{/if}</span><span class="ks">{#each r.keys as k}<kbd>{k}</kbd>{/each}</span></div>
          {/each}
        </section>
      {/each}
      <section>
        <h4>Not bound</h4>
        <p class="blurb">Everything else (archive views, sort, refresh, watch / mute, ...) is in the command palette: <kbd>⌘K</kbd> or <kbd>space space</kbd>.</p>
      </section>
      <section>
        <h4>Interrupt the agent</h4>
        <div class="r"><span>Outside text fields, twice within 0.5s</span><span class="ks"><kbd>esc esc</kbd></span></div>
        <div class="r"><span>Outside text fields (copy still works with a selection; cmd-c never interrupts)</span><span class="ks"><kbd>⌃c</kbd></span></div>
        <div class="r"><span>Queued messages come back into the message box</span><span class="ks"></span></div>
      </section>
      <section>
        <h4>Move to the background</h4>
        <div class="r"><span>Running commands / subagents go on in the background and the agent carries on (also the <em>bg</em> button on a running call). A call still in the foreground after 5 minutes (config <code>auto_background_secs</code>) moves by itself.</span><span class="ks"><kbd>⌃b ⌃b</kbd></span></div>
      </section>
      <section>
        <h4>Text fields</h4>
        <div class="r"><span>Send message (while the agent runs: steer it; empty box: send the queue now)</span><span class="ks"><kbd>enter</kbd></span></div>
        <div class="r"><span>Queue: hold the message until the agent's turn ends</span><span class="ks"><kbd>⌘enter</kbd><kbd>⌃enter</kbd></span></div>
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
  .hd { padding: 10px 14px; box-shadow: 0 1px 0 var(--border); display: flex; gap: 12px; align-items: baseline; }
  .dim { color: var(--fg-faint); font-size: var(--fs-sm); }
  .body { overflow-y: auto; padding: 8px 14px 14px; columns: 2 300px; column-gap: 28px; }
  section { break-inside: avoid; margin-bottom: 12px; }
  h4 { margin: 8px 0 4px; font-size: var(--fs-xs); text-transform: uppercase; letter-spacing: 0.07em; color: var(--fg-faint); }
  .r { display: flex; justify-content: space-between; gap: 10px; padding: 2px 0; }
  .blurb { margin: 0 0 4px; color: var(--fg-faint); font-size: var(--fs-xs); }
  .sc { color: var(--fg-faint); font-size: var(--fs-xs); font-style: normal; }
  .ks { display: flex; gap: 4px; flex-wrap: wrap; justify-content: flex-end; }
</style>
