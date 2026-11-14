<script lang="ts">
  // The agent's own task list (its TodoWrite / TaskCreate / TaskUpdate calls), on the right of
  // the transcript. Hidden while the agent has none; collapsible to a slim rail (remembered per
  // browser).
  import { store } from '../lib/app.svelte';
  import { todosOf } from '../lib/todos';
  import type { TaskView } from '../lib/types';

  let { task }: { task: TaskView } = $props();

  const KEY = 'orochi.todos.hidden';
  const load = () => {
    try { return localStorage.getItem(KEY) === '1'; } catch { return false; }
  };
  let hidden = $state(load());
  function toggle() {
    hidden = !hidden;
    try { hidden ? localStorage.setItem(KEY, '1') : localStorage.removeItem(KEY); } catch { /* storage unavailable */ }
  }

  const list = $derived(todosOf(store.transcripts[task.id]));
  const total = $derived(list?.items.length ?? 0);
  const done = $derived(list?.done ?? 0);
  const pct = $derived(total ? done / total : 0);
  const current = $derived(list?.items.find((t) => t.status === 'in_progress'));
  const live = $derived(task.agent_state === 'running');
  // Progress ring geometry (rail).
  const R = 9;
  const C = 2 * Math.PI * R;
</script>

{#if list}
  {#if hidden}
    <button class="rail" onclick={toggle} title={`Show the agent's tasks (${done} of ${total} done)${current ? `\nNow: ${current.active ?? current.title}` : ''}`} aria-label={`Show tasks, ${done} of ${total} done`}>
      <svg class="ring" viewBox="0 0 24 24" aria-hidden="true">
        <circle cx="12" cy="12" r={R} class="track" />
        <circle cx="12" cy="12" r={R} class="fill" stroke-dasharray={C} stroke-dashoffset={C * (1 - pct)} />
      </svg>
      <span class="rcount">{done}/{total}</span>
      <span class="rlabel">Tasks</span>
    </button>
  {:else}
    <aside class="panel" aria-label="Agent tasks">
      <header>
        <div class="htop">
          <h2>Tasks</h2>
          <span class="count" aria-label={`${done} of ${total} done`}>{done}<span class="of">/{total}</span></span>
          <button class="hide" onclick={toggle} title="Hide tasks" aria-label="Hide tasks">
            <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M6 3.5 10.5 8 6 12.5" /></svg>
          </button>
        </div>
        <div class="bar" role="progressbar" aria-valuemin={0} aria-valuemax={total} aria-valuenow={done}><i style:width={`${pct * 100}%`}></i></div>
      </header>
      <ol>
        {#each list.items as t (t.key)}
          <li class="item {t.status}" class:live={t.status === 'in_progress' && live}>
            <span class="mark" aria-hidden="true">
              {#if t.status === 'completed'}
                <svg viewBox="0 0 16 16"><path d="M4.5 8.2 7 10.6l4.6-5" /></svg>
              {/if}
            </span>
            <span class="txt">
              <span class="title">{t.status === 'in_progress' && t.active ? t.active : t.title}</span>
              <span class="sr-only">({t.status.replace('_', ' ')})</span>
            </span>
          </li>
        {/each}
      </ol>
      {#if done === total && total > 0}<p class="alldone">All done</p>{/if}
    </aside>
  {/if}
{/if}

<style>
  .panel {
    flex: none; width: 272px; min-height: 0; display: flex; flex-direction: column;
    border-left: 1px solid var(--border); background: var(--bg-elev);
    animation: slide 160ms var(--ease, ease-out);
  }
  @keyframes slide { from { opacity: 0; transform: translateX(8px); } to { opacity: 1; transform: none; } }
  header { padding: var(--sp-3) var(--sp-3) var(--sp-2) var(--sp-4); }
  .htop { display: flex; align-items: center; gap: var(--sp-2); }
  h2 { margin: 0; font-size: var(--fs-sm); font-weight: 650; letter-spacing: 0.02em; color: var(--fg-title, var(--fg)); }
  .count { font-size: var(--fs-sm); font-variant-numeric: tabular-nums; color: var(--fg); font-weight: 600; }
  .count .of { color: var(--fg-faint); font-weight: 400; }
  .hide { margin-left: auto; width: 24px; height: 24px; padding: 0; display: grid; place-items: center; border: 0; border-radius: var(--r-sm); background: transparent; color: var(--fg-faint); cursor: pointer; }
  .hide:hover { color: var(--fg); background: var(--ctl); }
  .hide svg { width: 14px; height: 14px; fill: none; stroke: currentColor; stroke-width: 1.6; stroke-linecap: round; stroke-linejoin: round; }
  .bar { margin-top: var(--sp-2); height: 3px; border-radius: 2px; background: var(--ctl); overflow: hidden; }
  .bar i { display: block; height: 100%; border-radius: inherit; background: linear-gradient(90deg, var(--accent), color-mix(in srgb, var(--ok) 80%, var(--accent))); transition: width 300ms var(--ease, ease-out); }

  ol { list-style: none; margin: 0; padding: var(--sp-1) var(--sp-2) var(--sp-3); overflow-y: auto; min-height: 0; flex: 1; }
  .item { position: relative; display: flex; gap: 10px; align-items: flex-start; padding: 7px var(--sp-2); border-radius: var(--r); font-size: var(--fs-sm); line-height: 1.4; color: var(--fg-dim); }
  /* The thread connecting the steps. */
  .item:not(:last-child)::before { content: ''; position: absolute; left: calc(var(--sp-2) + 7px); top: 26px; bottom: -6px; width: 1px; background: var(--border); }
  .item.completed:not(:last-child)::before { background: color-mix(in srgb, var(--ok) 45%, var(--border)); }
  .mark { flex: none; position: relative; z-index: 1; width: 15px; height: 15px; margin-top: 2px; border-radius: 50%; border: 1.5px solid var(--border-strong); background: var(--bg-elev); display: grid; place-items: center; transition: background 200ms, border-color 200ms; }
  .mark svg { width: 11px; height: 11px; fill: none; stroke: var(--bg-elev); stroke-width: 2.2; stroke-linecap: round; stroke-linejoin: round; }
  .completed .mark { background: var(--ok); border-color: var(--ok); }
  .completed .title { color: var(--fg-faint); text-decoration: line-through; text-decoration-color: color-mix(in srgb, var(--fg-faint) 50%, transparent); }
  .in_progress { color: var(--fg); background: color-mix(in srgb, var(--accent) 9%, transparent); }
  .in_progress .title { font-weight: 600; }
  .in_progress .mark { border-color: var(--accent); background: radial-gradient(circle, var(--accent) 0 3px, var(--bg-elev) 3.5px); }
  .in_progress.live .mark::after { content: ''; position: absolute; inset: -4px; border-radius: 50%; border: 1.5px solid transparent; border-top-color: var(--accent); animation: spin 0.9s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  .txt { min-width: 0; overflow-wrap: anywhere; }
  .alldone { margin: 0 var(--sp-4) var(--sp-3); font-size: var(--fs-xs); color: var(--ok); }

  .rail {
    flex: none; width: 40px; display: flex; flex-direction: column; align-items: center; gap: 6px; padding: var(--sp-3) 0;
    border: 0; border-left: 1px solid var(--border); border-radius: 0; background: var(--bg-elev); color: var(--fg-dim); cursor: pointer;
  }
  .rail:hover { color: var(--fg); background: var(--bg-hover); }
  .ring { width: 22px; height: 22px; transform: rotate(-90deg); }
  .ring circle { fill: none; stroke-width: 2.5; }
  .ring .track { stroke: var(--ctl); }
  .ring .fill { stroke: var(--accent); stroke-linecap: round; transition: stroke-dashoffset 300ms var(--ease, ease-out); }
  .rcount { font-size: var(--fs-xs); font-variant-numeric: tabular-nums; }
  .rlabel { writing-mode: vertical-rl; font-size: var(--fs-xs); letter-spacing: 0.08em; text-transform: uppercase; color: var(--fg-faint); }

  @media (prefers-reduced-motion: reduce) {
    .panel { animation: none; }
    .in_progress.live .mark::after { animation: none; }
  }
  /* Narrow panes: the open panel floats over the transcript instead of squeezing it. */
  @media (max-width: 900px) {
    .panel { max-width: 88vw; padding-bottom: env(safe-area-inset-bottom); position: absolute; z-index: 5; right: 0; top: 0; bottom: 0; box-shadow: -12px 0 32px -16px rgb(0 0 0 / 0.45); }
  }
  @media (max-width: 800px) {
    .hide { width: 44px; height: 44px; margin: -10px -6px -10px auto; }
    .rail { width: 44px; min-height: 44px; }
    .item { padding: 10px var(--sp-2); font-size: var(--fs-base); }
    .item:not(:last-child)::before { top: 30px; }
  }
  .sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
</style>
