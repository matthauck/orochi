<script lang="ts">
  import { onMount } from 'svelte';
  import { api, openTask, refetchRules, reloadRules, store, toggleRule, ui } from '../lib/app.svelte';
  import { relTime } from '../lib/format';
  import PrCommandsEditor from './PrCommandsEditor.svelte';
  import type { RulesStatus } from '../lib/types';

  let status = $state<RulesStatus | null>(null);
  onMount(() => {
    void refetchRules(true);
    api.rulesStatus().then((s) => (status = s)).catch(() => {});
  });
  const fmt = (o: Record<string, unknown>) =>
    Object.entries(o).map(([k, v]) => `${k}=${typeof v === 'object' ? JSON.stringify(v) : v}`).join(' ');
  const doName = (o: Record<string, unknown>) => Object.keys(o)[0] ?? '';
  const outcomeClass = (o: string) => (o === 'fired' ? 'ok' : o === 'failed' ? 'bad' : 'skip');
</script>

<div class="rules" data-scroll>
  <header>
    <h2>Rules</h2>
    <button class="ghost" onclick={() => void reloadRules()}>Reload rules.toml</button>
  </header>
  <p class="dim">
    {#if status}<span class="mono">{status.path}</span> · {status.rule_count} rule{status.rule_count === 1 ? '' : 's'}{#if status.loaded_at} · loaded {relTime(status.loaded_at, ui.now)} ago{/if}{/if}
    Rules start and wake agents, notify and tag. They can never approve anything.
  </p>
  {#if status?.error}<div class="err" role="alert">Last reload failed (previous rules kept): {status.error}</div>{/if}

  <PrCommandsEditor />

  {#each store.rules as r (r.name)}
    <div class="rule" class:off={!r.enabled} class:invalid={!!r.error}>
      <div class="r1">
        <label class="toggle" title={r.error ? 'Invalid rules cannot be enabled' : 'Enable / disable (stored locally; rules.toml is not changed)'}>
          <input type="checkbox" checked={r.enabled} disabled={!!r.error} onchange={() => void toggleRule(r.name)} />
          <strong>{r.name}</strong>
        </label>
        {#if r.builtin}<span class="chip" title="From [pr_commands] in config.toml (PR commands above); redefine a rule with this name in rules.toml to change it">built-in</span>{/if}
        {#if r.overridden}<span class="chip">overridden</span>{/if}
        <span class="grow"></span>
        <span class="dim">{r.fired_last_hour}/{r.max_per_hour} per hour{#if r.last_fired_at} · last {relTime(r.last_fired_at, ui.now)} ago{/if}</span>
      </div>
      {#if r.error}
        <div class="err">{r.error}</div>
      {:else}
        <div class="r2"><span class="mono">on {r.on}</span> <span class="mono dim">when {fmt(r.when) || '(always)'}</span> <span class="mono">do {doName(r.do)}</span></div>
      {/if}
      {#each r.warnings as w}<div class="warn">⚠ {w}</div>{/each}
    </div>
  {:else}
    <p class="dim">No rules. Copy <span class="mono">docs/examples/rules.toml</span> next to your config to get started.</p>
  {/each}

  <h3>Recent firings</h3>
  <table>
    <tbody>
      {#each store.firings as f (f.id)}
        <tr>
          <td class="dim" title={f.at}>{relTime(f.at, ui.now)}</td>
          <td>{f.rule}</td>
          <td class="mono">{f.event}</td>
          <td class="mono dim">{f.pr ? `${f.pr.owner}/${f.pr.repo}#${f.pr.number}` : ''}</td>
          <td><span class="o {outcomeClass(f.outcome)}">{f.outcome.replace('skipped_', 'skipped: ').replace('_', ' ')}</span></td>
          <td class="dim">{f.detail}{#if f.task_id && store.tasks[f.task_id]} · <button class="link" onclick={() => openTask(f.task_id!)}>task</button>{/if}</td>
        </tr>
      {:else}
        <tr><td class="dim">Nothing has fired yet.</td></tr>
      {/each}
    </tbody>
  </table>
</div>

<style>
  .rules { flex: 1; overflow-y: auto; padding: 14px 18px 40px; min-height: 0; }
  header { display: flex; align-items: center; justify-content: space-between; }
  h2 { margin: 0; font-size: var(--fs-md); }
  h3 { margin: 22px 0 6px; font-size: var(--fs-sm); }
  .dim { color: var(--fg-faint); font-size: var(--fs-xs); }
  .rule { border: 1px solid transparent; border-radius: var(--r-lg); padding: 8px 10px; margin: 8px 0; background: var(--bg-elev); }
  .rule.off { opacity: 0.7; }
  .rule.invalid { border-color: color-mix(in srgb, var(--err) 50%, transparent); }
  .r1 { display: flex; align-items: center; gap: 8px; }
  .toggle { display: flex; align-items: center; gap: 8px; cursor: pointer; }
  .grow { flex: 1; }
  .r2 { margin-top: 4px; font-size: var(--fs-xs); display: flex; gap: 12px; flex-wrap: wrap; }
  .chip { font-size: var(--fs-xs); border: 0; background: var(--ctl); border-radius: 9px; padding: 0 6px; color: var(--fg-dim); }
  .err { color: var(--err); font-size: var(--fs-sm); margin: 6px 0; }
  .warn { color: var(--warn); font-size: var(--fs-xs); margin-top: 3px; }
  table { border-collapse: collapse; width: 100%; font-size: var(--fs-sm); }
  td { padding: 3px 10px 3px 0; vertical-align: top; }
  @media (max-width: 800px) {
    .rules { padding: var(--sp-3) var(--sp-3) calc(40px + env(safe-area-inset-bottom)); overflow-x: hidden; }
    .dim { overflow-wrap: anywhere; }
    .r1 { flex-wrap: wrap; row-gap: 2px; }
    .toggle { min-height: 44px; }
    .link { min-height: 44px; min-width: 44px; padding: 0 var(--sp-2); }
    .toggle input { width: 22px; height: 22px; }
    .grow { flex: 1 0 100%; height: 0; }
    .r2 { flex-direction: column; gap: 2px; overflow-wrap: anywhere; }
    .r2 .mono { overflow-wrap: anywhere; }
    table, tbody { display: block; }
    tr { display: grid; grid-template-columns: 3rem minmax(0, 1fr) minmax(0, 8rem); gap: 0 var(--sp-2); padding: var(--sp-2) 0; border-bottom: 1px solid color-mix(in srgb, var(--border) 55%, transparent); }
    td { padding: 0; display: block; min-width: 0; overflow-wrap: anywhere; }
    td:nth-child(4) { grid-column: 1 / -1; grid-row: 2; }
    td:nth-child(5) { text-align: right; }
    td:nth-child(6) { grid-column: 1 / -1; }
    td:nth-child(6):empty, td:nth-child(4):empty { display: none; }
  }
  .o.ok { color: var(--ok); } .o.bad { color: var(--err); } .o.skip { color: var(--warn); }
</style>
