<script lang="ts">
  // An AskUserQuestion prompt: the agent's multiple-choice questions, answered in place.
  import { answerQuestion, decide } from '../lib/app.svelte';
  import { buildAnswers, emptyPick, givenAnswers, parseQuestions, setOther, toggleOther, togglePick, type Pick } from '../lib/questions';

  let {
    permissionId,
    input,
    decision,
    live,
    focus = false,
  }: { permissionId: string; input: unknown; decision: 'allow' | 'deny' | null; live: boolean; focus?: boolean } = $props();

  const qs = $derived(parseQuestions(input));
  const given = $derived(givenAnswers(input));
  let picks = $state<Pick[]>([]);
  let busy = $state(false);
  $effect(() => {
    if (picks.length !== qs.length) picks = qs.map(() => emptyPick());
  });
  const answers = $derived(buildAnswers(qs, picks));

  async function submit() {
    if (!answers || busy) return;
    busy = true;
    await answerQuestion(permissionId, answers);
    busy = false;
  }

  /** 1-9 pick an option of the first unanswered single question; enter submits. */
  function onkey(ev: KeyboardEvent) {
    const t = ev.target as HTMLElement;
    if (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA') {
      if (ev.key === 'Enter' && answers) {
        ev.preventDefault();
        void submit();
      }
      return;
    }
    ev.stopPropagation();
    if (ev.key === 'Enter' && answers) {
      ev.preventDefault();
      void submit();
      return;
    }
    const n = Number(ev.key);
    if (Number.isInteger(n) && n >= 1 && n <= 9) {
      const i = Math.max(0, picks.findIndex((p) => !p.labels.length && !p.otherOn));
      const q = qs[i];
      if (q?.options[n - 1]) {
        ev.preventDefault();
        picks[i] = togglePick(q, picks[i], q.options[n - 1].label);
      } else if (q && n === q.options.length + 1) {
        // The number after the last option is "Other": choose it and type.
        ev.preventDefault();
        if (!picks[i].otherOn) picks[i] = toggleOther(q, picks[i]);
        otherInputs[i]?.focus();
      }
    }
  }

  let otherInputs = $state<(HTMLInputElement | null)[]>([]);

  /** Clicking the "Other" row chooses it and puts the cursor in its text. */
  function pickOther(i: number) {
    picks[i] = toggleOther(qs[i], picks[i]);
    if (picks[i].otherOn) queueMicrotask(() => otherInputs[i]?.focus());
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
<div class="q" class:live class:focus data-question={permissionId} tabindex={live ? 0 : -1} role="group" aria-label="Question from the agent" onkeydown={live ? onkey : undefined}>
  <div class="qhead">
    <strong>{live ? 'Question' : decision === 'allow' ? 'Answered' : 'Skipped'}</strong>
    {#if live}<span class="hint">pick an answer{qs.length > 1 ? ' for each' : ''}, then Answer</span>{/if}
  </div>
  {#each qs as q, i (q.question)}
    <div class="one">
      <div class="qtext">
        {#if q.header}<span class="chip">{q.header}</span>{/if}
        <span>{q.question}</span>
        {#if q.multiSelect && live}<span class="hint">choose any</span>{/if}
      </div>
      {#if live}
        <div class="opts" role={q.multiSelect ? 'group' : 'radiogroup'}>
          {#each q.options as o, j (o.label)}
            {@const on = picks[i]?.labels.includes(o.label)}
            <button
              class="opt"
              class:on
              role={q.multiSelect ? 'checkbox' : 'radio'}
              aria-checked={on}
              onclick={() => (picks[i] = togglePick(q, picks[i], o.label))}
            >
              <span class="mark" class:box={q.multiSelect} aria-hidden="true"></span>
              <span class="otext">
                <span class="olabel">{#if i === 0 && j < 9}<kbd>{j + 1}</kbd>{/if}{o.label}</span>
                {#if o.description}<span class="odesc">{o.description}</span>{/if}
              </span>
            </button>
          {/each}
          <div class="opt otherrow" class:on={picks[i]?.otherOn ?? false}>
            <button
              class="othermark"
              role={q.multiSelect ? 'checkbox' : 'radio'}
              aria-checked={picks[i]?.otherOn ?? false}
              aria-label="Other"
              onclick={() => pickOther(i)}
            >
              <span class="mark" class:box={q.multiSelect} aria-hidden="true"></span>
              <span class="olabel">{#if i === 0 && q.options.length < 9}<kbd>{q.options.length + 1}</kbd>{/if}Other</span>
            </button>
            <input
              class="other"
              placeholder="Type your own answer…"
              aria-label="Other answer"
              bind:this={otherInputs[i]}
              value={picks[i]?.other ?? ''}
              onfocus={() => {
                if (!picks[i].otherOn && picks[i].other.trim()) picks[i] = toggleOther(q, picks[i]);
              }}
              oninput={(ev) => (picks[i] = setOther(q, picks[i], (ev.target as HTMLInputElement).value))}
            />
          </div>
        </div>
      {:else if given[q.question]}
        <div class="ans">{given[q.question]}</div>
      {/if}
    </div>
  {/each}
  {#if live}
    <div class="btns">
      <button class="primary" disabled={!answers || busy} onclick={submit}>Answer <kbd>enter</kbd></button>
      <button class="ghost" onclick={() => decide(permissionId, 'deny')} title="Tell the agent you'd rather not answer">Skip</button>
    </div>
  {/if}
</div>

<style>
  .q { border: 1px solid var(--border); border-radius: var(--r-lg); padding: var(--sp-3); background: var(--bg-elev); }
  .q.live { border-color: var(--accent); background: color-mix(in srgb, var(--accent) 6%, var(--bg-elev)); }
  .q.focus, .q:focus-visible { outline: none; box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent) 30%, transparent); }
  .qhead { display: flex; gap: var(--sp-2); align-items: baseline; margin-bottom: var(--sp-2); }
  .hint { color: var(--fg-faint); font-size: var(--fs-xs); }
  .one + .one { margin-top: var(--sp-3); }
  .qtext { display: flex; gap: var(--sp-2); align-items: baseline; flex-wrap: wrap; font-weight: 600; margin-bottom: var(--sp-2); }
  .chip { font-size: var(--fs-xs); font-weight: 600; padding: 1px 6px; border-radius: var(--r-sm); background: var(--bg-sunk); color: var(--fg-dim); }
  .opts { display: grid; gap: 6px; }
  .opt { display: flex; gap: var(--sp-2); align-items: flex-start; text-align: left; padding: var(--sp-2) var(--sp-3); border: 1px solid var(--border); border-radius: var(--r); background: var(--bg-elev); color: var(--fg); cursor: pointer; font: inherit; }
  .opt:hover { border-color: var(--border-strong); }
  .opt.on { border-color: var(--accent); background: color-mix(in srgb, var(--accent) 12%, var(--bg-elev)); }
  .mark { flex: none; width: 14px; height: 14px; margin-top: 3px; border: 2px solid var(--border-strong); border-radius: 50%; }
  .mark.box { border-radius: 3px; }
  .opt.on .mark { border-color: var(--accent); background: var(--accent); box-shadow: inset 0 0 0 2px var(--bg-elev); }
  .otext { display: grid; gap: 2px; min-width: 0; }
  .olabel { font-weight: 600; display: flex; gap: 6px; align-items: baseline; }
  .odesc { color: var(--fg-dim); font-size: var(--fs-sm); overflow-wrap: anywhere; }
  .otherrow { align-items: center; cursor: default; }
  .othermark { display: flex; gap: var(--sp-2); align-items: flex-start; flex: none; padding: 0; border: 0; background: none; color: inherit; font: inherit; cursor: pointer; }
  .other { flex: 1; min-width: 0; padding: var(--sp-1) var(--sp-2); border: 1px dashed var(--border-strong); border-radius: var(--r); background: var(--bg-elev); color: var(--fg); font: inherit; }
  .other:focus { border-style: solid; border-color: var(--accent); outline: none; }
  .ans { padding: var(--sp-1) var(--sp-3); border-left: 3px solid var(--accent); color: var(--fg); white-space: pre-wrap; overflow-wrap: anywhere; }
  .btns { display: flex; gap: var(--sp-2); margin-top: var(--sp-3); flex-wrap: wrap; }
  .btns kbd { margin-left: 4px; }
  @media (max-width: 800px) {
    .btns button { flex: 1; padding: 10px; font-size: var(--fs-base); }
    .opt { min-height: 52px; padding: var(--sp-3); align-items: center; gap: var(--sp-3); }
    .mark { width: 20px; height: 20px; margin-top: 0; }
    .olabel { font-size: var(--fs-base); }
    .odesc { font-size: var(--fs-sm); }
    .other { min-height: 48px; font-size: 16px; }
    .qtext { align-items: center; }
    .btns { position: sticky; bottom: 0; margin: var(--sp-3) calc(var(--sp-3) * -1) calc(var(--sp-3) * -1); padding: var(--sp-2) var(--sp-3); background: var(--bg-elev); border-top: 1px solid var(--border); border-radius: 0 0 var(--r-lg) var(--r-lg); z-index: 1; }
    .btns kbd, .olabel kbd { display: none; }
  }
</style>
