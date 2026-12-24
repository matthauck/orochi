//! Claude Code's per-session temp directories, `<tmp>/claude-<uid>/<project>/<session id>/`
//! (scratchpad, background job output). They can grow to many GB and outlive the session, so:
//!
//! * the hourly sweep removes those of sessions whose tasks were all archived or deleted at
//!   least `agent_tmp_retention_days` ago ([`AppState::prune_agent_tmp`], the only place that
//!   deletes; anything it cannot tell means keep);
//! * a live session's directory is never touched, since only the agent knows what it still
//!   needs: past `agent_tmp_warn_gb` the agent is asked to tidy it.
//!
//! Only directories named after a session in orochi's store are considered. One session can have
//! several: Claude uses a new `<project>` when the session moves to another directory.

use crate::state::{lock, AppState};
use orochi_core::{Notice, TaskId, Timestamp};
use orochi_store::HarnessSessionOwner;
use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// How every request to tidy starts, to label kept ones.
pub(crate) const MARK: &str = "[orochi: this session's temp directory";

pub(crate) const GB: u64 = 1 << 30;

/// Claude Code's temp root for this user (`CLAUDE_CODE_TMPDIR` replaces `/tmp`).
fn claude_root(tmpdir: Option<PathBuf>) -> Option<PathBuf> {
    let base = tmpdir
        .filter(|v| v.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    // SAFETY: geteuid has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    // Resolves macOS's /tmp symlink. The root itself is checked in `session_dirs`.
    let base = base.canonicalize().ok()?;
    Some(base.join(format!("claude-{me}")))
}

/// Claude's session ids are UUIDs. Anything else must not become part of a path we delete.
fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// A real directory (not a symlink) of this user.
fn is_own_dir(path: &Path) -> bool {
    // SAFETY: geteuid has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && m.uid() == me)
}

/// What a directory is renamed to while it is deleted, so that a session coming back meanwhile
/// gets a fresh one. A removal cut short leaves it for a later sweep.
const REMOVING: &str = ".orochi-removing";

/// The temp directories of `ids` under `root`, with their session id. With `leftovers` also what
/// an earlier removal left ([`REMOVING`]).
fn session_dirs(root: &Path, ids: &HashSet<String>, leftovers: bool) -> Vec<(String, PathBuf)> {
    if !is_own_dir(root) {
        return Vec::new();
    }
    let Ok(projects) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for project in projects.flatten().map(|e| e.path()) {
        if !is_own_dir(&project) {
            continue;
        }
        for id in ids.iter().filter(|id| is_uuid(id)) {
            let mut names = vec![id.clone()];
            if leftovers {
                names.push(format!("{id}{REMOVING}"));
            }
            for dir in names.iter().map(|n| project.join(n)) {
                if is_own_dir(&dir) {
                    out.push((id.clone(), dir));
                }
            }
        }
    }
    out
}

/// Visit `path` and everything under it without following symlinks, until `f` returns false.
/// Returns whether everything could be read and `f` never stopped it.
fn walk(path: &Path, f: &mut impl FnMut(&std::fs::Metadata) -> bool) -> bool {
    let mut todo = vec![path.to_path_buf()];
    let mut complete = true;
    while let Some(p) = todo.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            complete = false;
            continue;
        };
        if !f(&meta) {
            return false;
        }
        if !meta.is_dir() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&p) else {
            complete = false;
            continue;
        };
        for e in entries {
            match e {
                Ok(e) => todo.push(e.path()),
                Err(_) => complete = false,
            }
        }
    }
    complete
}

/// Bytes `path` takes on disk (sparse files count what they use), without what is mounted in it.
fn disk_usage(path: &Path) -> u64 {
    let Ok(top) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    let mut n = 0;
    walk(path, &mut |m| {
        if m.dev() == top.dev() {
            n += m.blocks() * 512;
        }
        true
    });
    n
}

/// The mount points in a Linux `mountinfo` file (paths there escape blanks as `\040`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn mount_points(mountinfo: &[u8]) -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    mountinfo
        .split(|b| *b == b'\n')
        .filter_map(|line| line.split(|b| *b == b' ').nth(4))
        .map(|p| {
            let mut out = Vec::with_capacity(p.len());
            let mut i = 0;
            while i < p.len() {
                let octal = (p[i] == b'\\')
                    .then(|| p.get(i + 1..i + 4))
                    .flatten()
                    .and_then(|d| std::str::from_utf8(d).ok())
                    .and_then(|d| u8::from_str_radix(d, 8).ok());
                out.push(octal.unwrap_or(p[i]));
                i += if octal.is_some() { 4 } else { 1 };
            }
            PathBuf::from(std::ffi::OsString::from_vec(out))
        })
        .collect()
}

/// Whether nothing is mounted at or under `dir`, as far as the mount table tells. Linux only: a
/// bind mount of the same filesystem has the same device number, which [`removable`] compares.
fn no_mounts_in(dir: &Path) -> bool {
    #[cfg(target_os = "linux")]
    return match (std::fs::read("/proc/self/mountinfo"), dir.canonicalize()) {
        (Ok(m), Ok(dir)) => !mount_points(&m).iter().any(|p| p.starts_with(&dir)),
        _ => false,
    };
    #[cfg(not(target_os = "linux"))]
    {
        let _ = dir;
        true
    }
}

/// Whether `dir` may be removed: every entry could be read, is this user's, is on the filesystem
/// `dir` itself is in (a removal would empty a disk image or remote mount) and last changed
/// before `cutoff`. By ctime: copied and unpacked files keep old mtimes.
fn removable(dir: &Path, cutoff: Timestamp) -> bool {
    let Some(Ok(parent)) = dir.parent().map(std::fs::symlink_metadata) else {
        return false;
    };
    // SAFETY: geteuid has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    no_mounts_in(dir)
        && walk(dir, &mut |m| {
            m.dev() == parent.dev() && m.uid() == me && m.ctime() < cutoff.timestamp()
        })
}

fn remove(dir: &Path) -> bool {
    let mut gone = dir.to_path_buf();
    if !dir.to_string_lossy().ends_with(REMOVING) {
        gone.as_mut_os_string().push(REMOVING);
        // Fails when a leftover is in the way: that one goes first, this one next time.
        if let Err(e) = std::fs::rename(dir, &gone) {
            tracing::debug!(dir = %dir.display(), error = %e, "renaming a session temp directory failed");
            return false;
        }
    }
    // Read-only directories (package caches) cannot be emptied otherwise.
    crate::bazel_pool::make_writable(&gone);
    // Does not follow symlinks.
    match std::fs::remove_dir_all(&gone) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(dir = %gone.display(), error = %e, "removing a session temp directory failed");
            false
        }
    }
}

/// Session ids no task needs any more: every task using one was archived or deleted by `cutoff`.
/// A task still needed keeps all ids of any task it shares one with, and so on: a fork's
/// conversation names files of the session it came from, also when that was a fork itself. It
/// keeps its parent's too, whose instructions may point to files there.
fn expired(owners: &[HarnessSessionOwner], cutoff: Timestamp) -> HashSet<String> {
    let mut kept_tasks: HashSet<&TaskId> = owners
        .iter()
        .filter(|o| o.gone_at.is_none_or(|g| g > cutoff))
        .map(|o| &o.task)
        .collect();
    loop {
        let before = kept_tasks.len();
        let kept: Vec<_> = owners
            .iter()
            .filter(|o| kept_tasks.contains(&o.task))
            .collect();
        let kept_ids: HashSet<&String> = kept.iter().map(|o| &o.harness_session_id).collect();
        kept_tasks.extend(kept.iter().filter_map(|o| o.parent.as_ref()));
        kept_tasks.extend(
            owners
                .iter()
                .filter(|o| kept_ids.contains(&o.harness_session_id))
                .map(|o| &o.task),
        );
        if kept_tasks.len() == before {
            return owners
                .iter()
                .map(|o| &o.harness_session_id)
                .filter(|id| !kept_ids.contains(id))
                .cloned()
                .collect();
        }
    }
}

impl AppState {
    /// Claude Code's temp root (`CLAUDE_CODE_TMPDIR` as the agents see it).
    async fn agent_tmp_root(&self) -> Option<PathBuf> {
        const VAR: &str = "CLAUDE_CODE_TMPDIR";
        let set = lock(&self.agent_tmp_root).clone();
        if set.is_some() {
            return set;
        }
        let tmpdir = match self.user_env.get().await {
            Some(env) => env.iter().find(|(k, _)| k == VAR).map(|(_, v)| v.into()),
            None => std::env::var_os(VAR).map(PathBuf::from),
        };
        claude_root(tmpdir)
    }

    async fn expired_sessions(&self, cutoff: Timestamp) -> HashSet<String> {
        match self.store.harness_session_owners().await {
            Ok(owners) => expired(&owners, cutoff),
            Err(e) => {
                tracing::warn!(error = %e, "session temp directories: listing sessions failed");
                HashSet::new()
            }
        }
    }

    /// Hourly: remove the temp directories of sessions whose tasks were all archived or deleted
    /// longer ago than `agent_tmp_retention_days` (0 = never), unless something in them changed
    /// since (the user may have resumed the session outside orochi). `now` is the current time
    /// (tests pass a later one). Returns how many were removed.
    pub async fn prune_agent_tmp(&self, now: Timestamp) -> usize {
        let days = self.config().agent_tmp_retention_days;
        let Some(root) = self.agent_tmp_root().await.filter(|_| days > 0) else {
            return 0;
        };
        let Some(cutoff) = now.checked_sub_signed(chrono::Duration::days(i64::from(days))) else {
            return 0;
        };
        let ids = self.expired_sessions(cutoff).await;
        let dirs = tokio::task::spawn_blocking(move || session_dirs(&root, &ids, true))
            .await
            .unwrap_or_default();
        let mut n = 0;
        for (id, dir) in dirs {
            let shown = dir.display().to_string();
            let checked = dir.clone();
            let ok = tokio::task::spawn_blocking(move || removable(&checked, cutoff))
                .await
                .unwrap_or(false);
            // All this took a while: the task may be back.
            if !ok || !self.expired_sessions(cutoff).await.contains(&id) {
                continue;
            }
            let removed = tokio::task::spawn_blocking(move || remove(&dir))
                .await
                .unwrap_or(false);
            if removed {
                tracing::info!(dir = %shown, "removed the temp directory of an archived task's session");
                n += 1;
            }
        }
        n
    }

    /// Hourly: ask the agent of each live session whose temp directories passed
    /// `limit` bytes (`agent_tmp_warn_gb`; 0 = never) to tidy them; again only once they
    /// doubled since.
    pub async fn nudge_large_agent_tmp(self: &Arc<Self>, limit: u64) {
        let Some(root) = self.agent_tmp_root().await.filter(|_| limit > 0) else {
            return;
        };
        let live: Vec<TaskId> = lock(&self.sessions).keys().cloned().collect();
        for task in live {
            // Not worth ending its wait for CI: the next sweep asks.
            if lock(&self.ci_waits).contains_key(&task) {
                continue;
            }
            let Ok(Some(session)) = self.store.latest_session_for_task(&task).await else {
                continue;
            };
            let Some(id) = session.harness_session_id else {
                continue;
            };
            let root = root.clone();
            let sizes = tokio::task::spawn_blocking(move || {
                session_dirs(&root, &HashSet::from([id]), false)
                    .into_iter()
                    .map(|(_, dir)| dir.join("scratchpad"))
                    .map(|dir| (disk_usage(&dir), dir))
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            let total: u64 = sizes.iter().map(|(n, _)| n).sum();
            {
                let mut asked = lock(&self.agent_tmp_asked);
                if total < limit {
                    asked.remove(&task);
                    continue;
                }
                if asked.get(&task).is_some_and(|last| total < last * 2) {
                    continue;
                }
                asked.insert(task.clone(), total);
            }
            self.ask_to_tidy(&task, total, &sizes).await;
        }
    }

    /// Steered in when the agent is at work, else kept for its next message: tidying is not
    /// worth a turn of its own.
    async fn ask_to_tidy(self: &Arc<Self>, task: &TaskId, total: u64, dirs: &[(u64, PathBuf)]) {
        let largest = dirs.iter().map(|(n, _)| *n).max().unwrap_or(0);
        let paths = dirs
            .iter()
            .filter(|(n, _)| *n >= largest / 10)
            .map(|(_, d)| format!("`{}`", d.display()))
            .collect::<Vec<_>>()
            .join(", ");
        let text = format!(
            "{MARK} holds {:.1} GB. When it suits your work, delete what you put in {paths} and \
             no longer need (build output, clones, logs). Keep what you or a running job still \
             use, work saved nowhere else, and files you pointed the user or another task to; \
             delete nothing outside it. No need to report this.]",
            total as f64 / GB as f64
        );
        let at_work = !self.is_draining() && self.session_handle(task).is_some_and(|h| h.running());
        let sent = if at_work {
            self.send_notice_automated(task, Notice::TempDirLarge, text)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        } else {
            self.store
                .replace_parent_hint(task, MARK, &text)
                .await
                .map_err(|e| e.to_string())
        };
        if let Err(e) = sent {
            tracing::warn!(%task, error = %e, "asking the agent to tidy its temp directory failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const B: &str = "bbbbbbbb-0000-4000-8000-000000000002";

    #[test]
    fn only_uuids_become_paths() {
        assert!(is_uuid(A));
        for bad in ["", "..", "fake-1", "../../../../../../../../../../../etc"] {
            assert!(!is_uuid(bad), "{bad}");
        }
    }

    #[test]
    fn a_session_expires_only_when_no_task_needs_it() {
        let now = orochi_core::now();
        let old = Some(now - chrono::Duration::days(5));
        let own = |id: &str, task: &str, parent: &str, gone_at| HarnessSessionOwner {
            harness_session_id: id.into(),
            task: TaskId(task.into()),
            parent: (!parent.is_empty()).then(|| TaskId(parent.into())),
            gone_at,
        };
        let owners = [
            own("alone", "1", "", old),
            own("recent", "2", "", Some(now)),
            // 5 (live) is a fork of 4, itself a fork of 3; both archived.
            own("a", "3", "", old),
            own("a", "4", "", old),
            own("b", "4", "", old),
            own("b", "5", "", None),
            own("c", "5", "", None),
            // A live subtask keeps its archived parent's; a live parent not its subtask's.
            own("parent", "6", "", old),
            own("child", "7", "6", None),
            own("done-child", "8", "7", old),
        ];
        let cutoff = now - chrono::Duration::days(3);
        assert_eq!(
            expired(&owners, cutoff),
            HashSet::from(["alone".into(), "done-child".into()])
        );
    }

    #[test]
    fn finds_every_dir_of_a_session_but_no_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("claude-1");
        for d in [format!("p1/{A}"), format!("p2/{A}"), format!("p1/{B}")] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::create_dir(root.join("p3")).unwrap();
        std::os::unix::fs::symlink(tmp.path(), root.join("p3").join(A)).unwrap();
        let ids = HashSet::from([A.to_string(), "..".to_string()]);
        let mut got: Vec<_> = session_dirs(&root, &ids, false)
            .into_iter()
            .map(|d| d.1)
            .collect();
        got.sort();
        assert_eq!(got, [root.join("p1").join(A), root.join("p2").join(A)]);
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        assert!(session_dirs(&link, &ids, true).is_empty());
    }

    #[test]
    fn only_a_tree_unchanged_since_the_cutoff_is_removable() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let deep = tmp.path().join("a/b");
        std::fs::create_dir_all(&deep).unwrap();
        let f = std::fs::File::create(deep.join("f")).unwrap();
        // An old mtime (unpacked, `cp -p`) does not make a new file old.
        f.set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();
        let (now, hour) = (orochi_core::now(), chrono::Duration::hours(1));
        assert!(!removable(tmp.path(), now - hour));
        assert!(removable(tmp.path(), now + hour));
        assert!(!removable(&tmp.path().join("missing"), now + hour));
        assert!(disk_usage(tmp.path()) < 1_000_000);
        // What cannot be read is kept (root reads everything).
        // SAFETY: geteuid has no preconditions and cannot fail.
        if unsafe { libc::geteuid() } != 0 {
            let mode = |m| std::fs::set_permissions(&deep, std::fs::Permissions::from_mode(m));
            mode(0o000).unwrap();
            assert!(!removable(tmp.path(), now + hour));
            mode(0o700).unwrap();
        }
    }

    #[test]
    fn removing_does_not_follow_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let (outside, dir) = (tmp.path().join("outside"), tmp.path().join("s"));
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("keep"), "x").unwrap();
        std::fs::create_dir(&dir).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("link")).unwrap();
        assert!(remove(&dir));
        assert!(!dir.exists() && outside.join("keep").exists());
    }

    #[test]
    fn a_removal_cut_short_is_found_again() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("p");
        let left = project.join(format!("{A}{REMOVING}"));
        std::fs::create_dir_all(left.join("x")).unwrap();
        let ids = HashSet::from([A.to_string()]);
        assert!(session_dirs(tmp.path(), &ids, false).is_empty());
        let found = session_dirs(tmp.path(), &ids, true);
        assert_eq!(found, [(A.to_string(), left.clone())]);
        // With the leftover in the way, the directory itself stays as it is.
        std::fs::create_dir_all(project.join(A).join("y")).unwrap();
        assert!(!remove(&project.join(A)) && project.join(A).join("y").exists());
        assert!(remove(&left) && remove(&project.join(A)));
        assert_eq!(std::fs::read_dir(&project).unwrap().count(), 0);
    }

    #[test]
    fn reads_mount_points() {
        let info = b"36 35 98:0 /src /tmp/a\\040b/src rw,noatime master:1 - ext4 /dev/sda rw\n\
            37 35 0:5 / /proc rw - proc proc rw\n";
        assert_eq!(
            mount_points(info),
            [Path::new("/tmp/a b/src"), Path::new("/proc")]
        );
    }

    #[test]
    fn the_root_follows_claudes_variable() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = claude_root(Some(tmp.path().into())).unwrap();
        assert_eq!(root.parent(), Some(base.as_path()));
        let default = claude_root(None);
        assert_eq!(claude_root(Some("".into())), default);
        assert_eq!(claude_root(Some("relative".into())), default);
    }
}
