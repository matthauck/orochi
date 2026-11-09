//! orch-git: bare repos, worktree slot pool, snapshots and structured diffs.
//! Shells out to the `git` CLI.

mod branch;
mod cleanup;
mod cmd;
mod diff;
mod error;
mod pool;
mod push;
mod repo;
mod slot;
mod snapshot;
mod url;
mod watch;

pub use branch::{branch_name, slugify};
pub use cleanup::{
    assess_branch, branch_exists, create_branch_at, delete_branch, BranchDisposition,
};
pub use diff::{
    diff, file_diff_from_patch, file_lines, language_for, Diff, DiffLine, DiffSide, DiffStats,
    FileDiff, FileStatus, Hunk, LineKind,
};
pub use error::{GitError, Result};
pub use pool::{
    add_slot, add_slot_unchecked, ensure_main, is_worktree_root, main_path, next_slot_name,
    prune_worktrees, purge_all_trash, purge_trash, refresh_main, remove_slot, trash_slot,
    MainRefresh, MAIN_NAME, TRASH_NAME,
};
pub use push::{
    branch_head, commits_ahead_of_default, push_commit, push_summary, CommitInfo, FileStat,
    PushSummary,
};
pub use repo::{
    add_repo, branch_in_other_worktree, checked_out_branches, current_branch,
    detect_default_branch, discover, ensure_pool, list_slots, Hooks, RepoConfig, RepoInfo,
    SlotInfo, REFSPEC,
};
pub use slot::{
    fetch, fetch_pr_head, live_base, merge_base, pr_head_ref, prepare_slot, prepare_slot_for_pr,
    refresh_slot_to_pr_head, release_slot, slot_status, PrepareResult, ReleaseOutcome, SlotStatus,
};
pub use snapshot::{
    list_snapshots, prune_snapshots, show_file, snapshot, snapshot_if_changed, snapshot_ref,
    snapshot_tree, tree_of, Snapshot,
};
pub use url::{parse_remote_url, RemoteSpec};
pub use watch::{watch_slot, SlotWatcher};
