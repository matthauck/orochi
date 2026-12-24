<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { fitVisualViewport } from '../lib/viewport';
  import { addRepo, completionsForRepo, createTask, removeRepo, setFollowUpStatus, store, ui, uploadNewAttachment } from '../lib/app.svelte';
  import PendingFilesList from './PendingFilesList.svelte';
  import SlashComplete from './SlashComplete.svelte';
  import { insertAtCaret, PendingFiles } from '../lib/pendingFiles.svelte';
  import { cloneText } from '../lib/repoclone';
  import TrustNote from './TrustNote.svelte';
  import { fuzzyFilter } from '../lib/fuzzy';
  import { isPageKey, pageRows } from '../lib/paging';
  import CodexSignedOutHint from './CodexSignedOutHint.svelte';
  import { VENDOR_LABEL, capsForModel, chipModels, effortsFor, modeAllowed, modelSuggestions, modelTitle, modelVendor, vendorDefaultModel } from '../lib/capabilities';
  import { AUTO_NOTE, choicesFor, createFields, defaultLabel, defaultsFor, modeRisk, type Vendor } from '../lib/taskSettings';

  let step = $state<'repo' | 'prompt'>(ui.newTask.repoId ? 'prompt' : 'repo');
  let repoId = $state<string | null>(ui.newTask.repoId);
  let query = $state('');
  let sel = $state(0);
  let prompt = $state(ui.newTask.prompt ?? '');
  let title = $state('');
  let busy = $state(false);
  let mode = $state('');
  let model = $state('');
  let effort = $state('');
  const opts = $derived(ui.options);
  // What the chosen model's backend can do (blank model = the configured default's).
  const caps = $derived(capsForModel(model, opts));
  const modeChoices = $derived(choicesFor('permission_mode', opts, 'work').filter((c) => c.value !== null && modeAllowed(caps, c.value)));
  const effortChoices = $derived(effortsFor(opts, caps, model.trim()));
  // Quick-pick chips show one vendor at a time (aliases only, so it stays short); ⌃. / ⌘. switches.
  const vendors = $derived((['anthropic', 'open_ai'] as Vendor[]).filter((v) => chipModels(opts, v).length));
  const defaultVendor = $derived(modelVendor(opts, defaultsFor(opts, 'work')?.model.value));
  let pickedVendor = $state<Vendor | null>(null);
  const chipVendor = $derived(model.trim() ? modelVendor(opts, model) : (pickedVendor ?? defaultVendor));
  const chips = $derived(chipModels(opts, chipVendor));
  // The model the new task will run (typed, else the configured default), so "Default" names its backend's own.
  const runModel = $derived(model.trim() || defaultsFor(opts, 'work')?.model.value || null);
  const backend = $derived({ vendor: chipVendor, model: runModel });
  /** Show `v`'s models and pick its default: the configured one when it is `v`'s, else the backend's own (Codex's), else its first chip. */
  function showVendor(v: Vendor) {
    if (v === chipVendor) return;
    pickedVendor = v;
    model = v === defaultVendor ? '' : (vendorDefaultModel(opts, v) ?? chipModels(opts, v)[0]?.value ?? '');
    modelAcOff = true;
  }
  function switchVendor() {
    if (vendors.length > 1) showVendor(vendors[(vendors.indexOf(chipVendor) + 1) % vendors.length]);
  }
  // A choice the new backend cannot do is dropped, so it is never sent.
  $effect(() => {
    if (mode && !modeAllowed(caps, mode)) mode = '';
    if (effort && !effortChoices.includes(effort)) effort = '';
  });
  const risk = $derived(mode ? modeRisk(mode, opts) : 'normal');
  // Model name autocomplete: catalog matches for the typed text while the box has focus (Esc closes until the next edit).
  let modelFocus = $state(false);
  let modelAcOff = $state(false);
  let modelSel = $state(0);
  const modelAc = $derived(modelFocus && !modelAcOff ? modelSuggestions(opts, model, null) : []);
  $effect(() => {
    modelAc;
    modelSel = 0;
  });
  function pickModel(v: string | undefined) {
    if (v === undefined) return;
    model = v;
    modelAcOff = true;
  }
  function modelKey(e: KeyboardEvent) {
    const n = modelAc.length;
    if (!n) return;
    if (e.key === 'ArrowDown' || (e.ctrlKey && e.key === 'n')) { e.preventDefault(); modelSel = (modelSel + 1) % n; }
    else if (e.key === 'ArrowUp' || (e.ctrlKey && e.key === 'p')) { e.preventDefault(); modelSel = (modelSel + n - 1) % n; }
    else if ((e.key === 'Tab' && !e.shiftKey) || (e.key === 'Enter' && !e.ctrlKey && !e.metaKey)) { e.preventDefault(); pickModel(modelAc[modelSel]?.value); }
    else if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); modelAcOff = true; }
  }
  let qInput: HTMLInputElement | undefined = $state();
  let pInput: HTMLTextAreaElement | undefined = $state();

  const isUrl = $derived(/^(git@|https?:\/\/|ssh:\/\/)\S+/.test(query.trim()));
  const repos = $derived(fuzzyFilter(store.repos, query.trim(), (r) => `${r.full_name ?? ''} ${r.name}`));
  const repo = $derived(store.repos.find((r) => r.id === repoId));

  $effect(() => {
    repos;
    sel = 0;
  });
  onMount(() => (step === 'repo' ? qInput : pInput)?.focus());

  // `/skill` autocomplete for the prompt: the picked repo's names (the user's own without a repo).
  const loadCompletions = () => completionsForRepo(repoId);

  const close = () => (ui.newTask.open = false);

  async function pick(i: number) {
    if (isUrl && i === repos.length) {
      // The daemon registers it at once and clones in the background; a task made now waits for it.
      busy = true;
      const r = await addRepo(query.trim());
      busy = false;
      if (r) toPrompt(r.id);
      return;
    }
    const r = repos[i]?.item;
    if (r?.clone?.state === 'failed') {
      // Retry the clone; the row stays here showing its progress.
      void addRepo(r.remote_url);
      return;
    }
    if (r) toPrompt(r.id);
  }
  function toPrompt(id: string) {
    repoId = id;
    step = 'prompt';
    queueMicrotask(() => pInput?.focus());
  }
  function repoKey(e: KeyboardEvent) {
    const n = repos.length + (isUrl ? 1 : 0);
    if (e.key === 'Escape') close();
    else if (e.key === 'ArrowDown' || (e.ctrlKey && e.key === 'n')) { e.preventDefault(); sel = Math.min(n - 1, sel + 1); }
    else if (e.key === 'ArrowUp' || (e.ctrlKey && e.key === 'p')) { e.preventDefault(); sel = Math.max(0, sel - 1); }
    else if (isPageKey(e.key)) { e.preventDefault(); const k = pageRows(qInput?.parentElement?.nextElementSibling, '.item'); sel = Math.max(0, Math.min(n - 1, sel + (e.key === 'PageDown' ? k : -k))); }
    else if (e.key === 'Enter') { e.preventDefault(); void pick(sel); }
  }
  // Files for the first message: paste, drop or pick; uploaded on create.
  const files = new PendingFiles();
  onDestroy(() => files.clear());
  let picker: HTMLInputElement | undefined = $state();
  let dragging = $state(false);
  function onPaste(e: ClipboardEvent) {
    const left = files.paste(e);
    if (left?.changed && pInput) insertAtCaret(pInput, left.text);
  }
  const hasFiles = (e: DragEvent) => !!e.dataTransfer && Array.from(e.dataTransfer.types).includes('Files');
  function onDragOver(e: DragEvent) {
    if (!hasFiles(e)) return;
    e.preventDefault();
    dragging = true;
  }
  function onDrop(e: DragEvent) {
    dragging = false;
    if (!hasFiles(e)) return;
    e.preventDefault();
    files.add(Array.from(e.dataTransfer?.files ?? []));
  }
  function onPick() {
    files.add(Array.from(picker?.files ?? []));
    if (picker) picker.value = '';
    pInput?.focus();
  }
  async function submit() {
    if (!repoId || !prompt.trim() || busy) return;
    busy = true;
    const batch = [...files.items];
    // A failed upload toasts why; the dialog stays as it is.
    const uploaded = await files.upload(batch, (f) => uploadNewAttachment(f, f.name || undefined));
    const t = uploaded && (await createTask(repoId, prompt.trim(), title.trim(), createFields({ permission_mode: mode, model, effort }), batch.map((p) => p.ref!.id)));
    busy = false;
    if (t) {
      // Started from a report follow-up: that follow-up is done now.
      const f = ui.newTask.followUp;
      const it = f && store.report[f.taskId]?.find((i) => i.id === f.itemId);
      if (it) void setFollowUpStatus(it, 'done');
      close();
    }
  }
  // On the whole form, so ctrl/cmd-enter creates from the title or a select too, not only the prompt.
  function promptKey(e: KeyboardEvent) {
    if (e.defaultPrevented) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      if (ui.newTask.repoId) close();
      else { step = 'repo'; queueMicrotask(() => qInput?.focus()); }
    } else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      void submit();
    } else if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key === '.') {
      e.preventDefault();
      switchVendor();
    }
  }
</script>

<div class="overlay full" use:fitVisualViewport role="presentation" onmousedown={(e) => { if (e.target === e.currentTarget) close(); }}>
  <div class="modal" role="dialog" aria-label="New task">
    {#if step === 'repo'}
      <div class="top"><span class="scope">New task · repo</span>
        <input bind:this={qInput} bind:value={query} onkeydown={repoKey} placeholder="Pick a repo, or paste a git URL to add one" spellcheck="false" autocomplete="off" enterkeyhint="go" autocapitalize="off" />
        <button class="ghost close-x" onclick={close} aria-label="Close">✕</button>
      </div>
      <div class="list">
        {#each repos as r, i}
          <div class="item" role="option" tabindex="-1" aria-selected={i === sel} onmousemove={() => (sel = i)} onclick={() => pick(i)} onkeydown={() => {}}>
            <span class="label">{r.item.full_name ?? r.item.name}</span>
            {#if r.item.clone?.state === 'failed'}
              <span class="detail err" title={r.item.clone.error ?? ''}>clone failed · enter to retry</span>
              <button class="link" onclick={(e) => { e.stopPropagation(); void removeRepo(r.item.id); }}>remove</button>
            {:else if r.item.clone}
              <span class="detail cloning">{cloneText(r.item.clone)}</span>
            {:else}
              <span class="detail">{r.item.default_branch}</span>
            {/if}
          </div>
        {/each}
        {#if isUrl}
          <div class="item" role="option" tabindex="-1" aria-selected={sel === repos.length} onmousemove={() => (sel = repos.length)} onclick={() => pick(repos.length)} onkeydown={() => {}}>
            <span class="label">Add repo {query.trim()}</span><span class="detail">{busy ? 'adding…' : 'clone in the background'}</span>
          </div>
          <div class="note"><TrustNote /></div>
        {/if}
        {#if repos.length === 0 && !isUrl}
          <div class="none">{store.repos.length === 0 ? 'No repos registered. Paste a remote URL to add one.' : 'No matching repos.'}</div>
        {/if}
      </div>
    {:else}
      <div class="top"><span class="scope">New task · {repo?.full_name ?? repo?.name}</span><span class="sp"></span><button class="ghost close-x" onclick={close} aria-label="Close">✕</button></div>
      <div class="form" role="presentation" onkeydown={promptKey}>
        <input type="text" bind:value={title} placeholder="Title (optional, derived from the prompt)" />
        <div class="pwrap" class:dragging role="presentation" ondragover={onDragOver} ondragleave={() => (dragging = false)} ondrop={onDrop}>
          <SlashComplete el={pInput} bind:value={prompt} load={loadCompletions} placement="auto" />
          <textarea bind:this={pInput} bind:value={prompt} rows="7" placeholder="What should the agent do?" onpaste={onPaste}></textarea>
          <PendingFilesList {files} disabled={busy} />
        </div>
        <div class="opts">
          <label>Mode
            <select bind:value={mode} class:auto={risk === 'auto'} class:danger={risk === 'dangerous'}>
              <option value="">{defaultLabel('permission_mode', opts, 'work', backend)}</option>
              {#each modeChoices as c}<option value={c.value} disabled={!c.enabled}>{c.label}{c.risk === 'dangerous' ? ' (dangerous)' : ''}</option>{/each}
            </select>
          </label>
          <label class="mlabel">Model
            <input bind:value={model} placeholder={defaultLabel('model', opts, 'work', backend)} spellcheck="false" autocomplete="off"
              role="combobox" aria-expanded={modelAc.length > 0} aria-controls="model-ac" aria-autocomplete="list"
              aria-activedescendant={modelAc.length ? `model-ac-${modelSel}` : undefined}
              oninput={() => (modelAcOff = false)} onkeydown={modelKey}
              onfocus={() => (modelFocus = true)} onblur={() => (modelFocus = false)} />
            {#if modelAc.length}
              <ul class="mac" id="model-ac" role="listbox">
                {#each modelAc as m, i}
                  <!-- mousedown, not click: the input's blur would close the list first -->
                  <li id="model-ac-{i}" role="option" aria-selected={i === modelSel} onmousedown={(e) => { e.preventDefault(); pickModel(m.value); }}>
                    <span>{m.label}</span>{#if m.label !== m.value}<span class="mid">{m.value}</span>{/if}<span class="mven">{VENDOR_LABEL[m.vendor]}</span>
                  </li>
                {/each}
              </ul>
            {/if}
          </label>
          {#if effortChoices.length}
            <label>Effort
              <select bind:value={effort}>
                <option value="">{defaultLabel('effort', opts, 'work', backend)}</option>
                {#each effortChoices as e}<option value={e}>{e}</option>{/each}
              </select>
            </label>
          {/if}
        </div>
        {#if chips.length}
          <div class="models" role="group" aria-label="Models">
            {#if vendors.length > 1}
              <div class="vtabs" role="tablist" aria-label="Vendor">
                {#each vendors as v}<button type="button" role="tab" class="vtab" class:on={v === chipVendor} aria-selected={v === chipVendor} title="Switch vendor (⌃. / ⌘.)" onclick={() => showVendor(v)}>{VENDOR_LABEL[v]}</button>{/each}
              </div>
            {/if}
            {#each chips as m}<button type="button" class="mchip" class:on={model.trim() === m.value} aria-pressed={model.trim() === m.value} title={modelTitle(opts, m.value)} onclick={() => (model = model.trim() === m.value ? '' : m.value)}>{m.label}</button>{/each}
          </div>
        {/if}
        <CodexSignedOutHint {model} />
        {#if risk === 'auto'}<div class="note auto">{AUTO_NOTE()}</div>{/if}
        {#if risk === 'dangerous'}<div class="note danger">Bypass permissions turns every permission check off, including orochi's approval flow.</div>{/if}
        <div class="row end">
          <span class="hint"><kbd>esc</kbd> back{#if vendors.length > 1} · <kbd>⌃.</kbd> vendor{/if} · <kbd>⌃enter</kbd> create</span>
          <input bind:this={picker} type="file" multiple hidden onchange={onPick} />
          <button type="button" disabled={busy} title="Attach files (or paste / drop them onto the prompt)" onclick={() => picker?.click()}>Attach</button>
          <button onclick={close}>Cancel</button>
          <button class="primary" disabled={!prompt.trim() || busy} onclick={submit}>{busy ? 'Creating…' : 'Create task'}</button>
        </div>
      </div>
    {/if}
  </div>
</div>

<style>
  .mlabel { position: relative; }
  .mac { position: absolute; top: 100%; left: 0; right: 0; z-index: 5; margin: 2px 0 0; padding: 3px; list-style: none; background: var(--bg-elev); border: 1px solid var(--border); border-radius: 5px; box-shadow: 0 4px 12px rgba(0, 0, 0, 0.25); }
  .mac li { display: flex; gap: 8px; align-items: baseline; padding: 3px 6px; border-radius: 4px; cursor: pointer; font-size: var(--fs-sm); color: var(--fg); }
  .mac li[aria-selected='true'] { background: var(--bg-sel); }
  .mac .mid { color: var(--fg-faint); font-family: var(--mono, monospace); font-size: var(--fs-xs); }
  .mac .mven { margin-left: auto; color: var(--fg-faint); font-size: var(--fs-xs); }
  .models { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; }
  .vtabs { display: inline-flex; margin-right: 6px; border: 1px solid var(--border); border-radius: 10px; overflow: hidden; }
  .vtab { font-size: var(--fs-xs); padding: 1px 8px; border: 0; border-radius: 0; background: transparent; color: var(--fg-faint); text-transform: uppercase; letter-spacing: 0.06em; }
  .vtab.on { background: var(--accent-soft); color: var(--fg); }
  .mchip { font-size: var(--fs-sm); padding: 1px 8px; border-radius: 10px; background: transparent; color: var(--fg-dim); }
  .mchip.on { border-color: var(--accent); color: var(--fg); }
  @media (max-width: 800px) { .mchip { min-height: 36px; padding: 0 12px; } .vtabs { flex: 1 0 100%; margin: 0 0 4px; } .vtab { flex: 1; min-height: 36px; } }
  .top { display: flex; align-items: center; gap: 8px; padding: 8px 10px; border-bottom: 1px solid var(--border); }
  .scope { font-size: var(--fs-xs); color: var(--accent); border: 0; background: var(--accent-soft); border-radius: 9px; padding: 0 7px; white-space: nowrap; }
  .top input { flex: 1; border: 0; box-shadow: none !important; background: transparent; font-size: var(--fs-base); }
  .list { overflow-y: auto; padding: 4px; }
  .note { padding: 0 4px; }
  .item { display: flex; gap: 10px; padding: 6px 8px; border-radius: 5px; cursor: pointer; }
  .detail.cloning { color: var(--accent); }
  .detail.err { color: var(--err); }
  .link { background: none; border: 0; padding: 0; color: var(--fg-dim); text-decoration: underline; cursor: pointer; font-size: var(--fs-xs); }
  .item[aria-selected='true'] { background: var(--bg-sel); }
  .label { flex: 1; } .detail { color: var(--fg-faint); font-size: var(--fs-xs); }
  .none { padding: 18px; color: var(--fg-faint); text-align: center; }
  .form { padding: 10px; display: flex; flex-direction: column; gap: 8px; }
  .pwrap { position: relative; display: flex; flex-direction: column; }
  textarea { resize: vertical; min-height: 120px; }
  .pwrap.dragging textarea { border-color: var(--accent); box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent) 28%, transparent); }
  .hint { flex: 1; color: var(--fg-faint); font-size: var(--fs-xs); }
  .row.end { margin-top: 0; }
  .opts { display: flex; gap: 8px; flex-wrap: wrap; }
  .opts label { display: flex; flex-direction: column; gap: 2px; font-size: var(--fs-xs); color: var(--fg-dim); flex: 1; min-width: 130px; }
  select.auto { border-color: var(--accent); color: var(--accent); font-weight: 600; }
  select.danger { border-color: var(--err); color: var(--err); font-weight: 700; }
  .note { font-size: var(--fs-sm); padding: 5px 8px; border-radius: 5px; color: var(--fg-dim); }
  .note.auto { border: 1px solid var(--accent); }
  .note.danger { border: 1px solid var(--err); color: var(--err); }
  .sp { flex: 1; }
  @media (max-width: 800px) {
    .modal { display: flex; }
    .top { padding: var(--sp-2) var(--sp-2) var(--sp-2) var(--sp-3); }
    .top input { font-size: 16px; min-height: 44px; }
    .scope { overflow: hidden; text-overflow: ellipsis; max-width: 70%; line-height: 24px; }
    .list { flex: 1; min-height: 0; overscroll-behavior: contain; }
    .item { min-height: 48px; align-items: center; padding: var(--sp-2) var(--sp-3); }
    .form { flex: 1; min-height: 0; overflow-y: auto; padding: var(--sp-3); gap: var(--sp-3); }
    .pwrap { flex: 1 1 auto; min-height: 140px; }
    textarea { flex: 1; min-height: 140px; resize: none; }
    .opts { flex-direction: column; }
    .opts label { font-size: var(--fs-sm); min-width: 0; }
    .opts select, .opts input { min-height: 44px; }
    .form > input { min-height: 44px; }
    .hint { display: none; }
    .link { min-height: 44px; padding: 0 var(--sp-2); font-size: var(--fs-sm); }
    .form .row.end { position: sticky; bottom: 0; background: var(--bg-elev); padding: var(--sp-2) 0; margin: 0; }
  }
</style>
