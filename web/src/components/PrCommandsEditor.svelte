<script lang="ts">
  // `[pr_commands]` editor (Rules view): what orochi types into PR sessions. Each field is one
  // line with `/skill` completion; Save writes only the changed keys to config.toml (the daemon
  // edits the file in place and reloads it).
  import { onMount } from 'svelte';
  import { api, completionsForRepo, refetchRules, toast } from '../lib/app.svelte';
  import { changedPrCommands, PR_COMMAND_FIELDS, prCommandError, prMessage } from '../lib/prcommands';
  import type { PrCommandKey, PrCommands } from '../lib/types';
  import SlashComplete from './SlashComplete.svelte';

  const EXAMPLE_URL = 'https://github.com/owner/repo/pull/42';
  let saved = $state<PrCommands | null>(null);
  let draft = $state<Record<PrCommandKey, string>>({ review: '', re_review: '', respond: '', ci_finished: '', conflicts: '' });
  let els = $state<Record<PrCommandKey, HTMLTextAreaElement | undefined>>({ review: undefined, re_review: undefined, respond: undefined, ci_finished: undefined, conflicts: undefined });
  let saving = $state(false);
  let error = $state<string | null>(null);

  function take(v: PrCommands) {
    saved = v;
    for (const { key } of PR_COMMAND_FIELDS) draft[key] = v[key];
  }
  onMount(() => {
    api.prCommands().then(take).catch((e) => (error = String(e?.message ?? e)));
  });
  const changes = $derived(saved ? changedPrCommands(saved, draft) : {});
  const dirty = $derived(Object.keys(changes).length > 0);
  const invalid = $derived(PR_COMMAND_FIELDS.some(({ key }) => !!prCommandError(draft[key])));
  const loadCompletions = () => completionsForRepo(null);

  async function save() {
    if (!dirty || invalid) return;
    saving = true;
    error = null;
    try {
      const v = await api.setPrCommands(changes);
      take(v);
      toast('PR commands saved to config.toml');
      void refetchRules(true);
    } catch (e) {
      error = String((e as Error)?.message ?? e);
    } finally {
      saving = false;
    }
  }
  function onKey(e: KeyboardEvent) {
    // One line: Enter saves (the slash popup takes Enter first while it is open).
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      void save();
    }
  }
</script>

<section class="prc" aria-labelledby="prc-h">
  <h3 id="prc-h">PR commands</h3>
  <p class="dim">
    What orochi types into PR sessions: a phrase, or a <span class="mono">/skill</span> of yours. The message is the value plus the PR's URL, nothing else.
    {#if saved?.path}Saved to <span class="mono">{saved.path}</span> under <span class="mono">[pr_commands]</span>.{/if}
  </p>
  {#if saved}
    {#each PR_COMMAND_FIELDS as f (f.key)}
      {@const err = prCommandError(draft[f.key])}
      <div class="row">
        <label for={`prc-${f.key}`}>{f.label}</label>
        <div class="field">
          <div class="box">
            <textarea id={`prc-${f.key}`} rows="1" spellcheck="false" bind:this={els[f.key]} bind:value={draft[f.key]}
              placeholder={f.key === 'review' ? saved.defaults.review : '(off)'} onkeydown={onKey} disabled={!saved.path}></textarea>
            <SlashComplete el={els[f.key]} bind:value={draft[f.key]} load={loadCompletions} />
          </div>
          <div class="meta">
            {#if err}<span class="err">{err}</span>
            {:else if draft[f.key].trim() || f.key === 'review'}<span class="dim">Sends <span class="mono">{prMessage(draft[f.key].trim() || saved.defaults[f.key], EXAMPLE_URL)}</span></span>
            {:else}<span class="dim">Off: this built-in rule does nothing.</span>{/if}
            <span class="dim">· {f.help}</span>
            {#if draft[f.key].trim() !== saved.defaults[f.key]}
              <button class="link" onclick={() => (draft[f.key] = saved!.defaults[f.key])}>Use default</button>
            {/if}
          </div>
        </div>
      </div>
    {/each}
    <div class="actions">
      <button class="primary" disabled={!dirty || invalid || saving || !saved.path} onclick={() => void save()}>{saving ? 'Saving…' : 'Save'}</button>
      {#if dirty}<button class="ghost" onclick={() => saved && take(saved)}>Revert</button>{/if}
      {#if !saved.path}<span class="dim">The daemon runs without a config file; nothing to save to.</span>{/if}
    </div>
  {/if}
  {#if error}<div class="err" role="alert">{error}</div>{/if}
</section>

<style>
  .prc { margin: 14px 0 6px; }
  h3 { margin: 0 0 4px; font-size: var(--fs-sm); }
  .dim { color: var(--fg-faint); font-size: var(--fs-xs); }
  .mono { font-family: var(--mono, ui-monospace, monospace); }
  .row { display: grid; grid-template-columns: 9rem 1fr; gap: 4px 12px; align-items: start; margin: 10px 0; }
  .row > label { padding-top: 5px; font-size: var(--fs-sm); }
  .box { position: relative; }
  textarea { width: 100%; box-sizing: border-box; resize: none; font-family: var(--mono, ui-monospace, monospace); font-size: var(--fs-sm); padding: 4px 8px; }
  .meta { display: flex; flex-wrap: wrap; gap: 4px 6px; margin-top: 3px; align-items: baseline; }
  .err { color: var(--err); font-size: var(--fs-xs); }
  .actions { display: flex; gap: 8px; align-items: center; margin-left: calc(9rem + 12px); }
  @media (max-width: 600px) {
    .row { grid-template-columns: 1fr; }
    .actions { margin-left: 0; flex-wrap: wrap; }
    .actions button { flex: 1; }
    textarea { font-size: 16px; min-height: 44px; padding: 8px 10px; }
    .meta { overflow-wrap: anywhere; }
    .meta .link { min-height: 44px; padding: 0 var(--sp-2); }
    .row > label { padding-top: 0; }
  }
</style>
