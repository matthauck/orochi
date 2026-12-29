//! orochi-git: bare repos, worktree slot pool, snapshots and structured diffs.
//! Shells out to the `git` CLI.

mod branch;
mod cleanup;
mod cmd;
mod diff;
mod error;
mod log;
mod pool;
mod push;
mod relocate;
mod repo;
mod seed;
mod slot;
mod snapshot;
mod trusted;
mod url;
mod watch;

pub use branch::{branch_name, slugify};
pub use cleanup::{
    assess_branch, branch_exists, branch_merge_state, create_branch_at, delete_branch,
    delete_branches, stale_branches, BranchDisposition, MergeState, StaleBranch, StaleKind,
};
pub use cmd::{set_ssh_auth_sock, SAFE_GIT_ARGS};
pub use diff::{
    diff, file_diff_from_patch, file_lines, language_for, Diff, DiffLine, DiffSide, DiffStats,
    FileDiff, FileStatus, Hunk, LineKind,
};
pub use error::{GitError, Result};
pub use log::{head_commit, log_range, ref_commit, resolve_commit_sha, LogCommit};
pub use pool::{
    add_slot, add_slot_unchecked, bare_present, ensure_main, is_worktree_root, main_path,
    next_slot_name, prune_worktrees, purge_all_trash, purge_trash, refresh_main, remove_slot,
    trash_slot, trashed_dirs, MainRefresh, MAIN_NAME, TRASH_NAME,
};
pub use push::{
    branch_head, commits_ahead_of_default, push_commit, push_summary, valid_branch_name,
    CommitInfo, FileStat, PushSummary,
};
pub use relocate::{rebase_path, registered_worktrees, repair_worktrees};
pub use repo::{
    add_repo, add_repo_at, add_repo_with_progress, bare_origin_url, branch_in_other_worktree,
    check_remote, checked_out_branches, cleanup_partial, current_branch, detect_default_branch,
    discover, ensure_pool, ensure_pool_with_progress, is_complete_layout, list_slots,
    parse_progress_line, plan_repo, plan_repo_flat, set_origin_url, upstream_branch,
    worktree_heads, CloneProgress, CloneStep, Hooks, RepoBazel, RepoConfig, RepoInfo,
    RepoJobserver, RepoLayout, SlotInfo, REFSPEC,
};
pub use seed::awaits_first_push;
pub use slot::{
    base_branch_exists, base_branches, carries_commit, fetch, fetch_pr_head, is_untrusted_checkout,
    live_base, merge_base, pr_head_ref, prepare_slot, prepare_slot_for_pr, refresh_slot_to_pr_head,
    release_slot, set_untrusted_checkout, slot_status, Checkout, PrepareResult, ReleaseOutcome,
    SlotStatus, UNTRUSTED_MARKER,
};
pub use snapshot::{
    list_snapshots, prune_snapshots, restore_tree, show_file, snapshot, snapshot_if_changed,
    snapshot_ref, snapshot_tree, tree_of, Snapshot, SHOW_FILE_MAX,
};
pub use trusted::{check_out_trusted, fetch_trusted, remove_trusted_checkout, trusted_file};
pub use url::{parse_remote_url, RemoteSpec};
pub use watch::{watch_slot, SlotWatcher};
