<script lang="ts">
  import { cancelApprove, discardDraft, draftFor, editDraft, openPr, openTask, requestApprove, setTab, store, ui } from '../lib/app.svelte';
  import { relTime } from '../lib/format';
  import type { Draft, DraftComment, ReviewVerdict } from '../lib/types';

  let { id }: { id: string } = $props();
  const d = $derived(draftFor(id));
  const editable = $derived(!!d && d.status === 'pending' && d.kind !== 'push' && d.kind !== 'reset_slot');

  // Local edit buffers, reset whenever the stored revision changes.
  let body = $state('');
  let event = $state<ReviewVerdict>('comment');
  let comments = $state<DraftComment[]>([]);
  let title = $state('');
  let base = $state('');
  let asDraft = $state(true);
  let newC = $state({ path: '', line: '', body: '' });
  let saving = $state(false);
  let sig = '';

  function load(x: Draft) {
    if (x.kind === 'review') {
      body = x.payload.body;
      event = x.payload.event;
      comments = structuredClone($state.snapshot(x.payload.comments)) as DraftComment[];
    } else if (x.kind === 'reply') {
      body = x.payload.body;
    } else if (x.kind === 'open_pr') {
      body = x.payload.body;
      title = x.payload.title;
      base = x.payload.base;
      asDraft = x.payload.draft;
    }
  }
  $effect(() => {
    const x = d;
    const s = x ? `${x.id}:${x.rev}` : '';
    if (x && s !== sig) {
      sig = s;
      load(x);
    }
  });

  const dirty = $derived.by(() => {
    const x = d;
    if (!x) return false;
    if (x.kind === 'review')
      return body !== x.payload.body || event !== x.payload.event || JSON.stringify(comments) !== JSON.stringify(x.payload.comments);
    if (x.kind === 'reply') return body !== x.payload.body;
    if (x.kind === 'open_pr')
      return body !== x.payload.body || title !== x.payload.title || base !== x.payload.base || asDraft !== x.payload.draft;
    return false;
  });

  async function save() {
    const x = d;
    if (!x || !dirty) return;
    saving = true;
    if (x.kind === 'review') await editDraft(x.id, { body, event, comments });
    else if (x.kind === 'reply') await editDraft(x.id, { body });
    else if (x.kind === 'open_pr') await editDraft(x.id, { body, title, base, draft: asDraft });
    saving = false;
  }
  function revert() {
    if (d) load(d);
  }
  function addComment() {
    const line = Number(newC.line);
    if (!newC.path.trim() || !Number.isInteger(line) || line < 1 || !newC.body.trim()) return;
    comments = [...comments, { path: newC.path.trim(), line, side: 'right', body: newC.body.trim() }];
    newC = { path: '', line: '', body: '' };
  }
  const kindLabel = { review: 'Review', reply: 'Reply', push: 'Push', open_pr: 'Open PR', reset_slot: 'Reset slot' } as const;
  const ref = $derived(d?.pr ?? null);
  const task = $derived(d?.task_id ? store.tasks[d.task_id] : null);
  const short = (s: string) => s.slice(0, 8);
</script>

{#if !d}
  <div class="state">Loading draft…</div>
{:else}
  <div class="draft" data-scroll>
    <header>
      <div class="t1">
        <span class="badge k-{d.kind}">{kindLabel[d.kind]}</span>
        <span class="badge st-{d.status}">{d.status}</span>
        <h2>{d.title}</h2>
      </div>
      <div class="meta">
        <span>from {d.source}{#if d.rule}: <strong>{d.rule}</strong>{/if}</span>
        <span title={d.created_at}>created {relTime(d.created_at, ui.now)} ago</span>
        {#if d.rev > 1}<span>revision {d.rev}</span>{/if}
        {#if ref}<button class="link" onclick={() => openPr(ref)}>{ref.owner}/{ref.repo}#{ref.number}</button>{/if}
        {#if task}<button class="link" onclick={() => openTask(task.id)}>task: {task.title}</button>{/if}
      </div>
      {#if d.error}<div class="err" role="alert">Last approval attempt failed: {d.error}</div>{/if}
      <p class="gate">Nothing is sent until you approve. {#if d.status === 'pending'}<kbd>y</kbd> approve · <kbd>x</kbd> discard{#if editable} · <kbd>e</kbd> edit{/if}{/if}</p>
    </header>

    {#if d.kind === 'review'}
      <section>
        <h3>Review</h3>
        <label class="field">Verdict
          <select bind:value={event} disabled={!editable}>
            <option value="comment">Comment</option>
            <option value="approve">Approve</option>
            <option value="request_changes">Request changes</option>
          </select>
        </label>
        <label class="field">Summary
          <textarea data-draft-body rows="7" bind:value={body} disabled={!editable}></textarea>
        </label>
        {#if d.payload.commit_id}<p class="dim">Pinned to commit <span class="mono">{short(d.payload.commit_id)}</span></p>{/if}
      </section>
      <section>
        <h3>Inline comments <span class="dim">{comments.length}</span></h3>
        {#each comments as c, i (i)}
          <div class="card">
            <div class="ch">
              <span class="mono">{c.path}:{c.line}</span><span class="dim">{c.side}</span>
              {#if editable}<button class="ghost small" onclick={() => (comments = comments.filter((_, j) => j !== i))} aria-label="Remove comment">Remove</button>{/if}
            </div>
            <textarea rows="2" bind:value={c.body} disabled={!editable}></textarea>
          </div>
        {:else}<p class="dim">No inline comments.</p>{/each}
        {#if editable}
          <form class="add" onsubmit={(e) => { e.preventDefault(); addComment(); }}>
            <input type="text" placeholder="path/to/file" bind:value={newC.path} />
            <input type="text" inputmode="numeric" class="ln" placeholder="line" bind:value={newC.line} />
            <input type="text" placeholder="comment" bind:value={newC.body} />
            <button type="submit">Add</button>
          </form>
        {/if}
      </section>
    {:else if d.kind === 'reply'}
      <section>
        <h3>Reply {#if d.payload.in_reply_to}<span class="dim">to comment {d.payload.in_reply_to}</span>{:else}<span class="dim">(conversation comment)</span>{/if}</h3>
        <textarea data-draft-body rows="7" bind:value={body} disabled={!editable}></textarea>
      </section>
    {:else if d.kind === 'open_pr'}
      <section>
        <h3>Pull request</h3>
        <label class="field">Title <input type="text" bind:value={title} disabled={!editable} /></label>
        <label class="field">Description <textarea data-draft-body rows="8" bind:value={body} disabled={!editable}></textarea></label>
        <div class="two">
          <label class="field">Base <input type="text" bind:value={base} disabled={!editable} /></label>
          <label class="field">Head <input type="text" value={d.payload.head} disabled /></label>
        </div>
        <label class="check"><input type="checkbox" bind:checked={asDraft} disabled={!editable} /> Open as draft PR</label>
        <p class="dim">in {d.payload.owner}/{d.payload.repo}</p>
      </section>
    {:else if d.kind === 'reset_slot'}
      <section>
        <h3>Reset slot <span class="mono">{d.payload.slot_name}</span></h3>
        <p class="dim">The slot is dirty ({d.payload.summary}). Approving discards everything in it (including untracked files), resets it to the default branch and leases it to the queued task. Nothing is reset until you approve.</p>
        {#if d.payload.branch}<p class="dim">Branch <span class="mono">{d.payload.branch}</span>{#if d.payload.head} at <span class="mono">{short(d.payload.head)}</span>{/if}</p>{/if}
        {#if d.payload.unpushed.length}
          <h4>{d.payload.unpushed.length} unpushed commit{d.payload.unpushed.length === 1 ? '' : 's'} (will be lost)</h4>
          <ul class="commits">{#each d.payload.unpushed as c (c)}<li class="mono">{c}</li>{/each}</ul>
        {/if}
        {#if d.payload.uncommitted.length}
          <h4>{d.payload.uncommitted.length} uncommitted path{d.payload.uncommitted.length === 1 ? '' : 's'} (will be lost)</h4>
          <ul class="commits">{#each d.payload.uncommitted as f (f)}<li class="mono">{f}</li>{/each}</ul>
        {/if}
      </section>
    {:else}
      <section>
        <h3>Push <span class="mono">{d.payload.branch}</span> → {d.payload.remote}</h3>
        <p class="dim">Pushes exactly <span class="mono">{short(d.payload.head_sha)}</span> to <span class="mono">{d.payload.remote}/{d.payload.branch}</span>, no force. If the branch moves before you approve, the push is refused.</p>
        <h4>{d.payload.ahead} commit{d.payload.ahead === 1 ? '' : 's'} ahead of <span class="mono">{d.payload.base}</span></h4>
        <ul class="commits">
          {#each d.payload.commits as c (c.sha)}<li><span class="mono">{short(c.sha)}</span> {c.subject}</li>{/each}
        </ul>
        <h4>{d.payload.files.length} file{d.payload.files.length === 1 ? '' : 's'} changed <span class="add-n">+{d.payload.additions}</span> <span class="del-n">−{d.payload.deletions}</span></h4>
        <table class="files">
          <tbody>
            {#each d.payload.files as f (f.path)}
              <tr><td class="mono">{f.path}</td><td class="add-n">+{f.additions}</td><td class="del-n">−{f.deletions}</td></tr>
            {/each}
          </tbody>
        </table>
        {#if task}<button class="link" onclick={() => { openTask(task.id); setTab('diff'); }}>See the full diff in the task</button>{/if}
      </section>
    {/if}

    {#if d.result}
      <section><h3>Result</h3><pre class="mono">{JSON.stringify(d.result, null, 2)}</pre></section>
    {/if}

    {#if d.status === 'pending'}
      <footer>
        {#if editable && dirty}
          <button class="primary" disabled={saving} onclick={save}>Save changes</button>
          <button class="ghost" onclick={revert}>Revert</button>
          <span class="dim">Save before approving.</span>
        {/if}
        <span class="grow"></span>
        <button class="danger" onclick={() => discardDraft(d.id)}>Discard <kbd>x</kbd></button>
        <button class="primary" disabled={dirty} onclick={() => { cancelApprove(); requestApprove(d.id); }}>Approve… <kbd>y</kbd></button>
      </footer>
    {/if}
  </div>
{/if}

<style>
  .draft { flex: 1; overflow-y: auto; padding: 14px 18px 80px; min-height: 0; }
  .state { padding: 28px; color: var(--fg-dim); }
  .t1 { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  h2 { margin: 0; font-size: var(--fs-md); }
  h3 { margin: 18px 0 6px; font-size: var(--fs-sm); }
  h4 { margin: 12px 0 4px; font-size: var(--fs-sm); color: var(--fg-dim); font-weight: 600; }
  .meta { display: flex; gap: 12px; flex-wrap: wrap; margin-top: 4px; color: var(--fg-dim); font-size: var(--fs-xs); }
  .badge { font-size: var(--fs-xs); border: 1px solid var(--border-strong); border-radius: 9px; padding: 0 7px; color: var(--fg-dim); text-transform: uppercase; letter-spacing: 0.04em; }
  .st-pending { color: var(--warn); border-color: var(--warn); }
  .st-approved { color: var(--ok); border-color: var(--ok); }
  .err { margin-top: 8px; padding: 6px 10px; border: 1px solid var(--err); color: var(--err); border-radius: 6px; font-size: var(--fs-sm); }
  .gate { color: var(--fg-faint); font-size: var(--fs-xs); margin: 8px 0 0; }
  .field { display: block; margin: 8px 0; font-size: var(--fs-xs); color: var(--fg-dim); }
  .field textarea, .field input, .field select, .card textarea { width: 100%; display: block; margin-top: 3px; font: inherit; }
  textarea { resize: vertical; }
  .two { display: grid; grid-template-columns: 1fr 1fr; gap: 10px; }
  .check { display: flex; gap: 6px; align-items: center; font-size: var(--fs-sm); margin: 6px 0; }
  .card { border: 1px solid var(--border); border-radius: 6px; padding: 6px 8px; margin: 6px 0; background: var(--bg-elev); }
  .ch { display: flex; gap: 8px; align-items: center; font-size: var(--fs-xs); margin-bottom: 4px; }
  .ch .small { margin-left: auto; padding: 0 6px; }
  .add { display: flex; gap: 6px; margin-top: 8px; }
  .add input { min-width: 0; flex: 1; }
  .add .ln { flex: 0 0 56px; }
  .commits { list-style: none; padding: 0; margin: 0; font-size: var(--fs-sm); }
  .commits li { padding: 2px 0; }
  .files { border-collapse: collapse; font-size: var(--fs-sm); width: 100%; }
  .files td { padding: 2px 8px 2px 0; }
  .add-n { color: var(--ok); } .del-n { color: var(--err); }
  .dim { color: var(--fg-faint); font-size: var(--fs-xs); }
  pre { background: var(--bg-elev); padding: 8px; border-radius: 6px; overflow: auto; font-size: var(--fs-xs); }
  footer { position: sticky; bottom: -80px; display: flex; gap: 8px; align-items: center; padding: 10px 0; background: linear-gradient(transparent, var(--bg) 30%); margin-top: 18px; }
  .grow { flex: 1; }
</style>
