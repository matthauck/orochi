<script lang="ts">
  import { tick } from 'svelte';
  import { cursorIndex, items, navigate, setCursor, sortTableBy, store, ui } from '../lib/app.svelte';
  import { relTime } from '../lib/format';
  import { prHost, type PrCol } from '../lib/lists';
  import { openTarget } from '../lib/nav';
  import RefreshButton from './RefreshButton.svelte';
  import { prSignal } from '../lib/rowsignal';

  const flat = $derived(items());
  const cur = $derived(cursorIndex(flat));
  const cursorKey = $derived(cur >= 0 ? flat[cur].key : null);
  const multiHost = $derived(new Set(Object.values(store.prs).map((p) => prHost(p))).size > 1);

  const ROLE: Record<string, string> = { author: 'mine', reviewer: 'reviewing', mentioned: 'involved', watching: 'involved' };
  const cols: Array<{ id: PrCol | 'updated' | 'status'; label: string; sortable: boolean; cls?: string }> = [
    { id: 'title', label: 'Title', sortable: true },
    { id: 'repo', label: 'Repo', sortable: true },
    { id: 'author', label: 'Author', sortable: true },
    { id: 'role', label: 'Role', sortable: true },
    { id: 'status', label: 'Status', sortable: false },
    { id: 'size', label: 'Size', sortable: true, cls: 'num' },
    { id: 'updated', label: 'Updated', sortable: true, cls: 'num' },
  ];
  function dirOf(id: string): 'asc' | 'desc' | null {
    if (id === 'updated') return ui.prColSort ? null : ui.prSort === 'oldest' ? 'asc' : 'desc';
    return ui.prColSort?.col === id ? ui.prColSort.dir : null;
  }
  function open(idx: number) {
    const r = openTarget(flat[idx]);
    if (!r) return;
    setCursor(idx);
    navigate(r);
  }
  function sigOf(i: (typeof flat)[number]) {
    const s = prSignal(i.prView, i.inbox);
    return s && s.text === 'draft' ? null : s;
  }
  let box: HTMLElement | undefined = $state();
  $effect(() => {
    const k = cursorKey;
    if (!k) return;
    void tick().then(() => box?.querySelector<HTMLElement>(`[data-key="${CSS.escape(k)}"]`)?.scrollIntoView({ block: 'nearest' }));
  });
</script>

<div class="wrap" bind:this={box}>
  <div class="bar"><span class="cnt">{flat.length} pull request{flat.length === 1 ? '' : 's'}</span><span class="grow"></span><RefreshButton /></div>
  {#if flat.length === 0}
    <div class="empty">
      {#if ui.filter.trim()}
        <p class="lead">No PRs match <strong>{ui.filter.trim()}</strong>.</p>
        <button class="sm" onclick={() => (ui.filter = '')}>Clear filter</button>
      {:else}
        <p class="lead">No open pull requests mirrored yet.</p>
      {/if}
    </div>
  {:else}
    <table aria-label="Pull requests">
      <thead>
        <tr>
          {#each cols as c}
            {@const d = dirOf(c.id)}
            <th class={c.cls} aria-sort={d === 'asc' ? 'ascending' : d === 'desc' ? 'descending' : undefined}>
              {#if c.sortable}
                <button class="h" class:on={!!d} onclick={(e) => { sortTableBy(c.id as PrCol | 'updated'); e.currentTarget.blur(); }} title="Sort by {c.label.toLowerCase()}">
                  {c.label}<span class="arr" aria-hidden="true">{d === 'asc' ? '▲' : d === 'desc' ? '▼' : ''}</span>
                </button>
              {:else}<span class="h">{c.label}</span>{/if}
            </th>
          {/each}
        </tr>
      </thead>
      <tbody>
        {#each flat as it, idx (it.key)}
          {@const p = it.prView}
          {@const sig = sigOf(it)}
          <tr class:cursor={cursorKey === it.key} data-key={it.key} aria-selected={cursorKey === it.key} onclick={() => open(idx)}>
            <td class="ttl"><div class="tc">
              {#if p?.unseen}<span class="dot" title="unseen activity"></span>{/if}
              <span class="t" class:unseen={p?.unseen}>{it.inbox?.title ?? ''}</span>
              {#if p?.draft}<span class="draft" title="Draft pull request">Draft</span>{/if}
            </div></td>
            <td class="dim">{#if p}{p.owner}/{p.repo}#{p.number}{:else}{it.pr?.repo}{/if}{#if multiHost && p}<span class="host">{prHost(p)}</span>{/if}</td>
            <td class="dim">{p ? `@${p.author}` : ''}</td>
            <td class="dim">{p ? (ROLE[p.my_role] ?? 'involved') : ''}</td>
            <td>
              {#if sig}<span class="sig {sig.tone}" title={sig.title ?? ''}><i></i>{sig.text}{#if sig.more}<span class="more">+{sig.more}</span>{/if}</span>{/if}
            </td>
            <td class="num">{#if p?.signals}<span class="add">+{p.signals.additions}</span> <span class="del">−{p.signals.deletions}</span>{/if}</td>
            <td class="num dim" title={p?.last_activity ?? ''}>{p ? relTime(p.last_activity, ui.now) : ''}</td>
          </tr>
        {/each}
      </tbody>
    </table>
  {/if}
</div>

<style>
  .wrap { height: 100%; overflow: auto; background: var(--bg-elev); }
  table { width: 100%; border-collapse: separate; border-spacing: 0; font-size: var(--fs-sm); }
  .bar { position: sticky; top: 0; z-index: 3; display: flex; align-items: center; gap: 8px; padding: 6px 12px; background: var(--bg-elev); border-bottom: 1px solid var(--border); font-size: var(--fs-xs); color: var(--fg-dim); }
  .grow { flex: 1; }
  th {
    position: sticky; top: 41px; z-index: 2; background: var(--bg); border-bottom: 1px solid var(--border-strong);
    text-align: left; font-size: var(--fs-xs); font-weight: 650; color: var(--fg-dim); padding: 0; white-space: nowrap;
  }
  th.num, td.num { text-align: right; }
  .h { display: inline-flex; align-items: center; gap: 4px; width: 100%; padding: 8px 12px; background: transparent; border: 0; border-radius: 0; font: inherit; color: inherit; cursor: pointer; }
  th.num .h { justify-content: flex-end; }
  span.h { cursor: default; }
  button.h:hover { background: var(--bg-hover); color: var(--fg); }
  .h.on { color: var(--accent); }
  .arr { font-size: 9px; width: 9px; }
  td { padding: 0 12px; height: 40px; border-bottom: 1px solid var(--border); white-space: nowrap; position: relative; }
  td.ttl { width: 100%; max-width: 0; min-width: 240px; overflow: hidden; text-overflow: ellipsis; }
  .tc { display: flex; align-items: center; min-width: 0; }
  .tc .t { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .tc .dot, .tc .draft { flex: none; }
  td.ttl .t { font-weight: 520; color: var(--fg); }
  td.ttl .t.unseen { font-weight: 700; }
  td.num { font-variant-numeric: tabular-nums; }
  td.dim { color: var(--fg-dim); }
  tbody tr { cursor: pointer; }
  tbody tr:hover td { background: var(--bg-hover); }
  tbody tr.cursor td { background: var(--bg-sel); }
  tbody tr.cursor td:first-child { box-shadow: inset 3px 0 0 var(--accent); }
  .dot { display: inline-block; width: 7px; height: 7px; border-radius: 50%; background: var(--accent); margin-right: 6px; vertical-align: 1px; }
  .draft { margin-left: 8px; font-size: 11px; font-weight: 600; color: var(--fg-faint); border: 1px solid var(--border-strong); border-radius: var(--r-pill); padding: 0 7px; line-height: 16px; }
  .host { margin-left: 8px; font-size: 11px; color: var(--fg-faint); }
  .add { color: var(--ok); } .del { color: var(--err); }
  .sig { display: inline-flex; align-items: center; gap: 5px; font-size: var(--fs-xs); font-weight: 600; }
  .sig i { width: 6px; height: 6px; border-radius: 50%; background: currentColor; }
  .sig .more { font-weight: 500; color: var(--fg-faint); }
  .sig.err { color: var(--err); } .sig.warn { color: var(--warn); } .sig.ok { color: var(--ok); }
  .sig.info { color: var(--accent); } .sig.dim { color: var(--fg-faint); font-weight: 500; }
  .empty { padding: var(--sp-6) var(--sp-5); color: var(--fg-dim); }
  .empty .lead { font-size: var(--fs-md); color: var(--fg); }
</style>
