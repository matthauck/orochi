//! Lease lifecycle: prepare a slot for a task branch, release it afterwards.

use crate::cmd::{run, run_hook, succeeds};
use crate::error::{GitError, Result};
use crate::repo::RepoConfig;
use crate::seed::{start_ref, SEED_REF};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrepareResult {
    pub branch: String,
    /// merge-base(branch, origin/<default>)
    pub base_commit: String,
    /// True when the branch did not exist yet and was created from origin/<default>.
    pub created: bool,
}

/// Whose code a slot holds, which decides whether the repo's hooks may run in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checkout {
    /// The user's own branch: `.orochi/repo.toml`'s `setup` / `teardown` hooks run.
    Own,
    /// Code someone else wrote (a PR head under review). No repo hook runs in it, and the
    /// slot is marked (see [`is_untrusted_checkout`]) until it is released, so nothing else
    /// runs its project's hooks either.
    Untrusted,
}

/// Name of the mark saying a checkout is [`Checkout::Untrusted`]. For a pool slot
/// `<root>/wt/<name>` it is the file `<root>/.bare/orochi-untrusted/<name>`: outside the
/// checkout and outside the slot's git dir, in a directory agents cannot write (Claude's rules
/// keep all of `.bare/`, Codex's sandbox keeps this directory read-only). Any other worktree
/// has it as a file in its own git dir, where earlier versions put every mark.
pub const UNTRUSTED_MARKER: &str = "orochi-untrusted";

async fn marker_path(dir: &Path) -> Result<PathBuf> {
    let git_dir = run(dir, &["rev-parse", "--absolute-git-dir"]).await?;
    Ok(Path::new(git_dir.trim()).join(UNTRUSTED_MARKER))
}

/// The marks of the slots `dir` is, or lies in: one for each `<root>/wt/<name>` going up.
/// Found from the layout alone, without asking git or reading anything a checkout holds.
fn slot_markers(dir: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    dir.ancestors().filter_map(|slot| {
        let wt = slot
            .parent()
            .filter(|p| p.file_name().is_some_and(|n| n == "wt"))?;
        let bare = wt.parent()?.join(".bare");
        let name = slot.file_name()?;
        bare.join("HEAD")
            .is_file()
            .then(|| bare.join(UNTRUSTED_MARKER).join(name))
    })
}

fn remove_mark(p: &Path) -> Result<()> {
    match std::fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Mark (or unmark) the worktree at `dir` as holding untrusted code.
pub async fn set_untrusted_checkout(dir: &Path, untrusted: bool) -> Result<()> {
    let abs = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    let slot_mark = slot_markers(&abs).next();
    if untrusted {
        let p = match slot_mark {
            Some(p) => {
                if let Some(parent) = p.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                p
            }
            None => marker_path(dir).await?,
        };
        std::fs::write(
            &p,
            b"PR head under review: no repo hooks or project settings\n",
        )?;
    } else {
        if let Some(p) = slot_mark {
            remove_mark(&p)?;
        }
        remove_mark(&marker_path(dir).await?)?;
    }
    Ok(())
}

/// Whether the checkout around `dir` holds untrusted code (a slot prepared with
/// [`Checkout::Untrusted`] and not released since). Callers run the checkout's hooks on
/// `false`, so when git cannot say and `dir` is inside a checkout, the answer is `true`.
/// A directory that is not in a checkout: `false`.
pub async fn is_untrusted_checkout(dir: &Path) -> bool {
    let abs = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    let real = std::fs::canonicalize(&abs).ok();
    let forms = || std::iter::once(&abs).chain(real.as_ref());
    // A mark that cannot be looked at counts as there.
    let there = |p: PathBuf| p.try_exists().unwrap_or(true);
    if forms().any(|d| slot_markers(d).any(there)) {
        return true;
    }
    match marker_path(dir).await {
        Ok(p) => there(p),
        Err(error) => {
            let checkout = forms().any(|d| {
                d.ancestors()
                    .any(|a| a.join(".git").symlink_metadata().is_ok())
            });
            if checkout {
                tracing::warn!(dir = %dir.display(), %error,
                    "cannot tell whose code this checkout holds; treating it as untrusted");
            }
            checkout
        }
    }
}

/// After the switch: run the repo's `setup` hook in a [`Checkout::Own`] slot (dropping a stale
/// untrusted mark); an untrusted one gets none.
async fn after_switch(
    slot_path: &Path,
    branch: &str,
    default_branch: &str,
    config: &RepoConfig,
    checkout: Checkout,
    pr: Option<u64>,
) -> Result<()> {
    if checkout == Checkout::Untrusted {
        if config.hooks.setup.is_some() {
            tracing::info!(?pr, %branch, "untrusted checkout: setup hook not run");
        }
        return Ok(());
    }
    set_untrusted_checkout(slot_path, false).await?;
    if let Some(setup) = &config.hooks.setup {
        let t = std::time::Instant::now();
        run_hook(
            "setup",
            setup,
            slot_path,
            &[
                ("OROCHI_BRANCH", branch),
                ("OROCHI_DEFAULT_BRANCH", default_branch),
            ],
        )
        .await?;
        tracing::info!(
            ?pr,
            setup_ms = t.elapsed().as_millis() as u64,
            "prepare slot: setup hook done"
        );
    }
    Ok(())
}

/// A worktree made with `--no-checkout` that nothing has populated yet: HEAD has files but the
/// index is empty. Switching away from it needs `-f` (the "deleted" files are not user changes).
async fn is_unchecked(slot_path: &Path) -> bool {
    // Cheap on a huge checkout: look for the index file instead of listing it. A
    // `--no-checkout` worktree has none (or an empty one) until something populates it.
    let has_index = match run(slot_path, &["rev-parse", "--git-path", "index"]).await {
        Ok(p) => {
            let p = std::path::PathBuf::from(p.trim());
            let p = if p.is_relative() {
                slot_path.join(p)
            } else {
                p
            };
            std::fs::metadata(&p).map(|m| m.len() > 32).unwrap_or(false)
        }
        Err(_) => true,
    };
    if has_index {
        return false;
    }
    run(slot_path, &["ls-tree", "--name-only", "HEAD"])
        .await
        .map(|o| !o.is_empty())
        .unwrap_or(false)
}

/// Fetch, switch the slot to `branch` (creating it from `origin/<default>` if new), run setup
/// (only for [`Checkout::Own`]).
pub async fn prepare_slot(
    slot_path: &Path,
    branch: &str,
    default_branch: &str,
    config: &RepoConfig,
    checkout: Checkout,
) -> Result<PrepareResult> {
    if checkout == Checkout::Untrusted {
        // Before the switch, so the untrusted code is never there unmarked.
        set_untrusted_checkout(slot_path, true).await?;
    }
    if let Err(e) = fetch(slot_path).await {
        // Offline is survivable as long as origin/<default> already exists.
        tracing::warn!(error = %e, "fetch failed; continuing with cached refs");
    }
    let start = start_ref(slot_path, default_branch).await?;
    let local = format!("refs/heads/{branch}");
    let exists = succeeds(slot_path, &["rev-parse", "--verify", "--quiet", &local]).await?;
    let force: &[&str] = if is_unchecked(slot_path).await {
        &["-f"]
    } else {
        &[]
    };
    if exists {
        let mut args = vec!["switch"];
        args.extend(force);
        args.push(branch);
        run(slot_path, &args).await?;
    } else {
        let mut args = vec!["switch"];
        args.extend(force);
        args.extend(["--no-track", "-C", branch, start.as_str()]);
        run(slot_path, &args).await?;
    }
    let base_commit = merge_base(slot_path, branch, default_branch).await?;
    after_switch(slot_path, branch, default_branch, config, checkout, None).await?;
    Ok(PrepareResult {
        branch: branch.to_string(),
        base_commit,
        created: !exists,
    })
}

/// Refs whose commits came from the remote although they are not `refs/remotes/*`: fetched PR
/// heads (a PR's commits are someone's pushes, even after its branch is deleted on merge).
pub(crate) const PR_HEADS_GLOB: &str = "--glob=refs/orochi/pr/*";

/// Local ref that holds the fetched head of PR `number` (outside `refs/remotes/origin/*` so
/// `fetch --prune` never removes it).
pub fn pr_head_ref(number: u64) -> String {
    format!("refs/orochi/pr/{number}")
}

/// Fetch `refs/pull/<number>/head` from `origin` into [`pr_head_ref`]; returns the commit sha.
/// Works from a slot or the bare repo. Unlike the default-branch fetch, failure is an error.
pub async fn fetch_pr_head(dir: &Path, number: u64) -> Result<String> {
    let local = pr_head_ref(number);
    let spec = format!("+refs/pull/{number}/head:{local}");
    run(dir, &["fetch", "origin", &spec]).await?;
    run(
        dir,
        &["rev-parse", "--verify", &format!("{local}^{{commit}}")],
    )
    .await
}

/// Like [`prepare_slot`] but the branch starts at the head of PR `number`
/// (`refs/pull/<n>/head`, fetched fresh). An existing `branch` is fast-forwarded to the PR
/// head; one with commits the PR head lacks is refused (it would be reset, losing them).
/// A review of someone else's PR passes [`Checkout::Untrusted`]: no setup hook runs.
pub async fn prepare_slot_for_pr(
    slot_path: &Path,
    branch: &str,
    number: u64,
    default_branch: &str,
    config: &RepoConfig,
    checkout: Checkout,
) -> Result<PrepareResult> {
    // Cheap, so before the (slow) fetches.
    if let Some(other) = crate::repo::branch_in_other_worktree(slot_path, branch).await? {
        return Err(GitError::Layout(format!(
            "branch {branch} is already checked out in the worktree at {}",
            other.display()
        )));
    }
    // Only what is needed, in one round trip: the default branch (for the merge base) and the
    // PR head. A full `git fetch origin` on a big repo can take minutes.
    let t = std::time::Instant::now();
    let default_spec = format!("+refs/heads/{default_branch}:refs/remotes/origin/{default_branch}");
    let pr_spec = format!("+refs/pull/{number}/head:{}", pr_head_ref(number));
    match run(slot_path, &["fetch", "origin", &default_spec, &pr_spec]).await {
        Ok(_) => {}
        Err(e) => {
            tracing::warn!(error = %e, "targeted fetch failed; retrying the parts separately");
            if let Err(e) = run(slot_path, &["fetch", "origin", &default_spec]).await {
                tracing::warn!(error = %e, "default branch fetch failed; continuing with cached refs");
            }
            fetch_pr_head(slot_path, number).await?;
        }
    }
    run(
        slot_path,
        &[
            "rev-parse",
            "--verify",
            &format!("{}^{{commit}}", pr_head_ref(number)),
        ],
    )
    .await?;
    tracing::info!(
        pr = number,
        fetch_ms = t.elapsed().as_millis() as u64,
        "prepare PR slot: fetched default branch and PR head"
    );
    let t = std::time::Instant::now();
    crate::push::check_branch(branch)?;
    let local = format!("refs/heads/{branch}");
    let exists = succeeds(slot_path, &["rev-parse", "--verify", "--quiet", &local]).await?;
    let pr_ref = pr_head_ref(number);
    // `switch -C` below resets the branch: never throw away commits that are not in the PR.
    if exists && !succeeds(slot_path, &["merge-base", "--is-ancestor", &local, &pr_ref]).await? {
        return Err(GitError::BranchDiverged(format!(
            "local branch {branch} has commits that are not in PR #{number}'s head; \
             push or rename it (or delete it if you do not need it) and try again"
        )));
    }
    if checkout == Checkout::Untrusted {
        set_untrusted_checkout(slot_path, true).await?;
    }
    let mut args = vec!["switch"];
    if is_unchecked(slot_path).await {
        args.push("-f");
    }
    args.extend(["--no-track", "-C", branch, pr_ref.as_str()]);
    run(slot_path, &args).await?;
    tracing::info!(
        pr = number,
        switch_ms = t.elapsed().as_millis() as u64,
        "prepare PR slot: switched to PR head"
    );
    let base_commit = merge_base(slot_path, branch, default_branch).await?;
    after_switch(
        slot_path,
        branch,
        default_branch,
        config,
        checkout,
        Some(number),
    )
    .await?;
    Ok(PrepareResult {
        branch: branch.to_string(),
        base_commit,
        created: !exists,
    })
}

/// Move a review slot's branch to the PR's current head (after new pushes), without hooks.
/// The slot stays (or becomes) marked [`Checkout::Untrusted`]. Refuses when the worktree has
/// uncommitted changes. Returns the new merge base with `origin/<default_branch>`.
pub async fn refresh_slot_to_pr_head(
    slot_path: &Path,
    branch: &str,
    number: u64,
    default_branch: &str,
) -> Result<String> {
    let status = slot_status(slot_path).await?;
    if !status.uncommitted.is_empty() {
        return Err(GitError::Layout(format!(
            "worktree has uncommitted changes in {} file(s)",
            status.uncommitted.len()
        )));
    }
    if let Err(e) = fetch(slot_path).await {
        tracing::warn!(error = %e, "fetch failed; continuing with cached refs");
    }
    fetch_pr_head(slot_path, number).await?;
    set_untrusted_checkout(slot_path, true).await?;
    run(
        slot_path,
        &["switch", "--no-track", "-C", branch, &pr_head_ref(number)],
    )
    .await?;
    merge_base(slot_path, branch, default_branch).await
}

/// `git fetch origin --prune` (works from a slot or the bare repo).
pub async fn fetch(dir: &Path) -> Result<()> {
    run(dir, &["fetch", "origin", "--prune"]).await?;
    Ok(())
}

/// Whether `rev` holds commit `sha` as more than default-branch history: `sha` is an ancestor
/// of `rev` and not of `origin/<default_branch>`. False when git cannot say.
pub async fn carries_commit(dir: &Path, rev: &str, sha: &str, default_branch: &str) -> bool {
    if sha.is_empty() || sha.starts_with('-') || rev.starts_with('-') {
        return false;
    }
    let ancestor =
        |of: String| async move { succeeds(dir, &["merge-base", "--is-ancestor", sha, &of]).await };
    let origin = format!("refs/remotes/origin/{default_branch}");
    matches!(ancestor(rev.to_string()).await, Ok(true))
        && !matches!(ancestor(origin).await, Ok(true))
}

/// merge-base(branch, origin/<default>); call again after a fetch to refresh the base.
pub async fn merge_base(dir: &Path, branch: &str, default_branch: &str) -> Result<String> {
    let origin_default = format!("refs/remotes/origin/{default_branch}");
    let local = format!("refs/heads/{branch}");
    match run(dir, &["merge-base", &local, &origin_default]).await {
        Ok(b) => Ok(b),
        // Cut from the seed of an empty clone, with nothing (or unrelated history) on origin.
        Err(e) => run(dir, &["merge-base", &local, SEED_REF])
            .await
            .map_err(|_| e),
    }
}

/// The live base of a worktree: the newest of merge-base(HEAD, origin/<default>) and
/// merge-base(HEAD, <default>) (whichever refs exist; "newest" = the candidate that descends
/// from the other). Unlike [`merge_base`] this follows whatever is checked out right now (a
/// merge/rebase onto newer main, a branch switch, a branch cut from a newer local main).
/// Errors when HEAD is detached with unrelated history or neither ref exists; callers fall back
/// to the stored base.
pub async fn live_base(dir: &Path, default_branch: &str) -> Result<String> {
    let remote = format!("refs/remotes/origin/{default_branch}");
    let local = format!("refs/heads/{default_branch}");
    let a = run(dir, &["merge-base", "HEAD", &remote]).await;
    let b = run(dir, &["merge-base", "HEAD", &local]).await;
    match (a, b) {
        (Ok(a), Ok(b)) => {
            if a == b
                || succeeds(dir, &["merge-base", "--is-ancestor", &a, &b])
                    .await
                    .unwrap_or(false)
            {
                Ok(b)
            } else {
                Ok(a)
            }
        }
        (Ok(x), Err(_)) | (Err(_), Ok(x)) => Ok(x),
        // Cut from the seed of an empty clone; origin's history is unrelated.
        (Err(e), Err(_)) => run(dir, &["merge-base", "HEAD", SEED_REF])
            .await
            .map_err(|_| e),
    }
}

/// Branch names a diff can be based on: `origin`'s branches and local ones, most recently
/// committed first, without duplicates or `HEAD`; at most `limit`.
pub async fn base_branches(dir: &Path, limit: usize) -> Result<Vec<String>> {
    let out = run(
        dir,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)",
            "refs/remotes/origin",
            "refs/heads",
        ],
    )
    .await?;
    let mut seen = std::collections::HashSet::new();
    let mut names = Vec::new();
    for r in out.lines() {
        let name = r
            .strip_prefix("refs/remotes/origin/")
            .or_else(|| r.strip_prefix("refs/heads/"))
            .unwrap_or(r);
        if name.is_empty() || name == "HEAD" || !seen.insert(name.to_string()) {
            continue;
        }
        names.push(name.to_string());
        if names.len() >= limit {
            break;
        }
    }
    Ok(names)
}

/// Whether `branch` names a branch of `origin` or a local one in `dir`.
pub async fn base_branch_exists(dir: &Path, branch: &str) -> bool {
    for r in [
        format!("refs/remotes/origin/{branch}"),
        format!("refs/heads/{branch}"),
    ] {
        if succeeds(dir, &["show-ref", "--verify", "--quiet", &r])
            .await
            .unwrap_or(false)
        {
            return true;
        }
    }
    false
}

/// What would be lost by resetting a slot.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SlotStatus {
    pub branch: Option<String>,
    pub head: Option<String>,
    /// `git status --porcelain` lines (modified, staged and untracked-not-ignored files).
    pub uncommitted: Vec<String>,
    /// `git log --oneline` of commits not on any remote-tracking ref or fetched PR head, less
    /// those whose changes already landed on `origin/HEAD` (rebased, cherry-picked, squashed).
    pub unpushed: Vec<String>,
}

impl SlotStatus {
    pub fn is_clean(&self) -> bool {
        self.uncommitted.is_empty() && self.unpushed.is_empty()
    }
}

pub async fn slot_status(slot_path: &Path) -> Result<SlotStatus> {
    let branch = run(slot_path, &["symbolic-ref", "--short", "-q", "HEAD"])
        .await
        .ok()
        .filter(|s| !s.is_empty());
    let head = run(slot_path, &["rev-parse", "--verify", "-q", "HEAD"])
        .await
        .ok();
    let status = run(slot_path, &["status", "--porcelain"]).await?;
    let uncommitted = status.lines().map(str::to_string).collect();
    let unpushed = if head.is_some() {
        run(
            slot_path,
            &[
                "log",
                "--oneline",
                "HEAD",
                "--not",
                "--remotes",
                PR_HEADS_GLOB,
                crate::seed::SEED_GLOB,
            ],
        )
        .await?
        .lines()
        .map(str::to_string)
        .collect()
    } else {
        vec![]
    };
    let unpushed = drop_landed(slot_path, unpushed).await;
    Ok(SlotStatus {
        branch,
        head,
        uncommitted,
        unpushed,
    })
}

/// The upstream default branch a task's work lands on.
const LANDED_ON: &str = "refs/remotes/origin/HEAD";

/// Commits no remote ref contains may still have landed: rebased or cherry-picked onto the
/// default branch, or squash-merged on the forge (its branch deleted since). Those are not at
/// risk. When merging HEAD into `origin/HEAD` would change nothing, all of it has landed;
/// otherwise drop only the commits whose patch is upstream (`git cherry`). On a git error the
/// list stays as is: a needless warning beats lost work.
async fn drop_landed(dir: &Path, unpushed: Vec<String>) -> Vec<String> {
    if unpushed.is_empty() {
        return unpushed;
    }
    if content_landed(dir).await.unwrap_or(false) {
        return vec![];
    }
    let Ok(cherry) = run(dir, &["cherry", LANDED_ON, "HEAD"]).await else {
        return unpushed;
    };
    let upstream: Vec<&str> = cherry
        .lines()
        .filter_map(|l| l.strip_prefix("- "))
        .collect();
    unpushed
        .into_iter()
        .filter(|line| {
            let short = line.split_whitespace().next().unwrap_or("");
            short.is_empty() || !upstream.iter().any(|full| full.starts_with(short))
        })
        .collect()
}

/// Whether HEAD adds nothing to `origin/HEAD`: a 3-way merge of the two yields upstream's tree.
/// (A conflicting merge exits non-zero, so it counts as not landed.)
async fn content_landed(dir: &Path) -> Result<bool> {
    let upstream_tree = run(dir, &["rev-parse", &format!("{LANDED_ON}^{{tree}}")]).await?;
    let merged = run(
        dir,
        &[
            "merge-tree",
            "--write-tree",
            "--no-messages",
            LANDED_ON,
            "HEAD",
        ],
    )
    .await?;
    Ok(merged.lines().next() == Some(upstream_tree.as_str()))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ReleaseOutcome {
    /// Slot was reset to a clean detached state.
    Released,
    /// Nothing was changed: unpushed commits or uncommitted changes exist and `force` was false.
    NeedsConfirmation { status: SlotStatus },
}

/// Release a slot: check for unsaved work (unless `force`), run teardown (not in an untrusted
/// checkout), detach, clean, reset, and drop the untrusted mark.
pub async fn release_slot(
    slot_path: &Path,
    default_branch: &str,
    config: &RepoConfig,
    force: bool,
) -> Result<ReleaseOutcome> {
    let status = slot_status(slot_path).await?;
    if !force && !status.is_clean() {
        return Ok(ReleaseOutcome::NeedsConfirmation { status });
    }
    let untrusted = is_untrusted_checkout(slot_path).await;
    if let (Some(td), false) = (&config.hooks.teardown, untrusted) {
        if let Err(e) = run_hook("teardown", td, slot_path, &[]).await {
            if !force {
                return Err(e);
            }
            tracing::warn!(error = %e, "teardown failed; continuing (forced)");
        }
    }
    let start = start_ref(slot_path, default_branch).await?;
    let have_start = succeeds(slot_path, &["rev-parse", "--verify", "--quiet", &start]).await?;
    let mut args = vec!["switch", "--detach", "--discard-changes"];
    if have_start {
        args.push(&start);
    }
    run(slot_path, &args).await?;
    let excludes: Vec<String> = config
        .clean_exclude
        .iter()
        .map(|e| format!("-e{e}"))
        .collect();
    let mut clean = vec!["clean", "-fdx"];
    clean.extend(excludes.iter().map(String::as_str));
    run(slot_path, &clean).await?;
    run(slot_path, &["reset", "--hard"]).await?;
    if untrusted {
        set_untrusted_checkout(slot_path, false).await?;
    }
    Ok(ReleaseOutcome::Released)
}
