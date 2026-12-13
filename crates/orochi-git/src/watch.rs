//! Debounced filesystem watcher for a slot directory.
//!
//! On Linux (inotify) every directory needs its own watch. notify's recursive mode walks the
//! whole tree following symlinks, including excluded directories: a pnpm `node_modules`
//! (symlinks into `.pnpm` that link back into it) makes that walk explode, pinning its thread
//! and memory. So there the slot is walked here instead, skipping `.git`, `excludes` and
//! symlinks, with one non-recursive watch per directory, and new directories are watched as
//! they appear. Elsewhere (FSEvents, Windows) the OS watches recursively without following
//! symlinks, so notify's recursive mode is used as is.

use crate::error::Result;
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Emits a `()` tick after a burst of changes settles. Dropping it stops watching.
pub struct SlotWatcher {
    rx: mpsc::Receiver<()>,
    _watcher: Shared,
    task: JoinHandle<()>,
}

#[cfg(target_os = "linux")]
type Shared = std::sync::Arc<std::sync::Mutex<RecommendedWatcher>>;
#[cfg(not(target_os = "linux"))]
type Shared = RecommendedWatcher;

impl SlotWatcher {
    /// Wait for the next debounced change tick; `None` if the watcher died.
    pub async fn changed(&mut self) -> Option<()> {
        self.rx.recv().await
    }
}

impl Drop for SlotWatcher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn ignored(slot: &Path, path: &Path, excludes: &[String]) -> bool {
    let rel = path.strip_prefix(slot).unwrap_or(path);
    rel.components().any(|c| {
        let c = c.as_os_str().to_string_lossy();
        c == ".git" || excludes.iter().any(|e| *e == c)
    })
}

/// Visit `root` (when it is a real directory) and every directory below it, without following
/// symlinks or entering `.git` or `excludes`. `visit` runs on each directory before its entries
/// are read (the watcher adds its watch there, see [`watch_tree`]); `false` stops the walk.
/// True when any visited directory had entries.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn walk_dirs(
    slot: &Path,
    root: &Path,
    excludes: &[String],
    mut visit: impl FnMut(&Path) -> bool,
) -> bool {
    let is_dir = std::fs::symlink_metadata(root).is_ok_and(|m| m.is_dir());
    if !is_dir || ignored(slot, root, excludes) {
        return false;
    }
    let mut populated = false;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if !visit(&dir) {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            populated = true;
            // `file_type` does not follow symlinks.
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                let p = entry.path();
                if !ignored(slot, &p, excludes) {
                    stack.push(p);
                }
            }
        }
    }
    populated
}

/// The directories [`walk_dirs`] visits.
#[cfg(test)]
fn watch_dirs(slot: &Path, root: &Path, excludes: &[String]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk_dirs(slot, root, excludes, |d| {
        out.push(d.to_path_buf());
        true
    });
    out
}

/// Watch `slot` recursively; ignores `.git` and any path component listed in `excludes`
/// (e.g. `target`, `node_modules`). Must be called inside a tokio runtime.
pub fn watch_slot(slot: &Path, excludes: &[String], debounce: Duration) -> Result<SlotWatcher> {
    let slot: PathBuf = std::fs::canonicalize(slot)?;
    let excludes = excludes.to_vec();
    let (raw_tx, mut raw_rx) = mpsc::unbounded_channel::<()>();
    let (tick_tx, tick_rx) = mpsc::channel::<()>(1);

    let watcher = start(&slot, &excludes, move || {
        let _ = raw_tx.send(());
    })?;

    let task = tokio::spawn(async move {
        while raw_rx.recv().await.is_some() {
            // Wait until the burst goes quiet.
            loop {
                match tokio::time::timeout(debounce, raw_rx.recv()).await {
                    Ok(Some(())) => continue,
                    Ok(None) => return,
                    Err(_) => break,
                }
            }
            // A full channel means a tick is already pending; that is enough.
            let _ = tick_tx.try_send(());
        }
    });
    Ok(SlotWatcher {
        rx: tick_rx,
        _watcher: watcher,
        task,
    })
}

#[cfg(not(target_os = "linux"))]
fn start(
    slot: &Path,
    excludes: &[String],
    tick: impl Fn() + Send + 'static,
) -> Result<RecommendedWatcher> {
    let slot_cb = slot.to_path_buf();
    let excludes = excludes.to_vec();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res {
            if matches!(ev.kind, notify::EventKind::Access(_)) {
                return;
            }
            if ev.paths.iter().any(|p| !ignored(&slot_cb, p, &excludes)) {
                tick();
            }
        }
    })?;
    watcher.watch(slot, RecursiveMode::Recursive)?;
    Ok(watcher)
}

#[cfg(target_os = "linux")]
fn start(
    slot: &Path,
    excludes: &[String],
    tick: impl Fn() + Send + Sync + 'static,
) -> Result<Shared> {
    use notify::event::ModifyKind;
    use notify::EventKind;
    use std::sync::{Arc, Mutex};

    // Paths that may be new directories, watched by the thread below: `watch` cannot be
    // called from the callback (it runs on notify's event loop, which `watch` waits on).
    let (new_tx, new_rx) = std::sync::mpsc::channel::<PathBuf>();
    let tick = Arc::new(tick);
    let tick_cb = Arc::clone(&tick);
    let slot_cb = slot.to_path_buf();
    let excludes_cb = excludes.to_vec();
    let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(ev) = res else { return };
        if matches!(ev.kind, EventKind::Access(_)) {
            return;
        }
        let mut any = false;
        for p in &ev.paths {
            if ignored(&slot_cb, p, &excludes_cb) {
                continue;
            }
            any = true;
            if matches!(
                ev.kind,
                EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(_))
            ) {
                let _ = new_tx.send(p.clone());
            }
        }
        if any {
            tick_cb();
        }
    })?;
    let shared = Arc::new(Mutex::new(watcher));

    let mut full = false;
    {
        let mut w = shared.lock().unwrap_or_else(|e| e.into_inner());
        watch_tree(&mut w, slot, slot, excludes, &mut full);
    }

    // Holds a weak handle: dropping the `SlotWatcher` drops the watcher and its callback (the
    // only sender), which ends this thread.
    let weak = Arc::downgrade(&shared);
    let slot = slot.to_path_buf();
    let excludes = excludes.to_vec();
    std::thread::Builder::new()
        .name("orochi-slot-watch".into())
        .spawn(move || {
            while let Ok(p) = new_rx.recv() {
                if full {
                    continue;
                }
                let Some(shared) = weak.upgrade() else { return };
                let mut w = shared.lock().unwrap_or_else(|e| e.into_inner());
                // Entries made before this watch existed raised no event: report them.
                if watch_tree(&mut w, &slot, &p, &excludes, &mut full) {
                    tick();
                }
            }
        })?;
    Ok(shared)
}

/// Watch `root` and every directory below it, each directory's watch added before its entries
/// are read: a subdirectory made after the read raises an event on the new watch, one made
/// before is found by the read, so none is missed (listing first and watching after left a
/// window where one was neither). True when a watched directory already had entries (made
/// before its watch, so no event reported them).
#[cfg(target_os = "linux")]
fn watch_tree(
    w: &mut RecommendedWatcher,
    slot: &Path,
    root: &Path,
    excludes: &[String],
    full: &mut bool,
) -> bool {
    if *full {
        return false;
    }
    walk_dirs(slot, root, excludes, |dir| add(w, dir, full))
}

/// Watch one directory; `false` once the inotify watch limit is reached (then `full` is set
/// and nothing more is added: changes below unwatched directories go unseen).
#[cfg(target_os = "linux")]
fn add(w: &mut RecommendedWatcher, dir: &Path, full: &mut bool) -> bool {
    match w.watch(dir, RecursiveMode::NonRecursive) {
        Ok(()) => true,
        Err(e) if matches!(e.kind, notify::ErrorKind::MaxFilesWatch) => {
            tracing::warn!(
                dir = %dir.display(),
                "inotify watch limit reached; some slot changes will not refresh the diff \
                 (raise fs.inotify.max_user_watches)"
            );
            *full = true;
            false
        }
        // Removed meanwhile, unreadable, ...: skip it.
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn watch_dirs_skips_symlinks_git_and_excludes() {
        let tmp = tempfile::tempdir().unwrap();
        let slot = tmp.path().canonicalize().unwrap();
        for d in ["src/a", ".git/objects", "node_modules/.pnpm/x", "docs"] {
            std::fs::create_dir_all(slot.join(d)).unwrap();
        }
        // A link back up (a cycle) and one to a directory outside the slot.
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(outside.path().join("big/deep")).unwrap();
        std::os::unix::fs::symlink(&slot, slot.join("src/up")).unwrap();
        std::os::unix::fs::symlink(outside.path(), slot.join("out")).unwrap();

        let mut got: Vec<_> = watch_dirs(&slot, &slot, &["node_modules".into()])
            .into_iter()
            .map(|p| {
                p.strip_prefix(&slot)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        got.sort();
        assert_eq!(got, ["", "docs", "src", "src/a"]);

        // A new directory: just it and what is below it; an excluded or linked one: nothing.
        let sub: Vec<_> = watch_dirs(&slot, &slot.join("src"), &[]);
        assert_eq!(sub.len(), 2);
        assert!(watch_dirs(
            &slot,
            &slot.join("node_modules/.pnpm"),
            &["node_modules".into()]
        )
        .is_empty());
        assert!(watch_dirs(&slot, &slot.join("out"), &[]).is_empty());
    }
}
