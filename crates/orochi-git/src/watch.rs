//! Debounced filesystem watcher for a slot directory.

use crate::error::Result;
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Emits a `()` tick after a burst of changes settles. Dropping it stops watching.
pub struct SlotWatcher {
    rx: mpsc::Receiver<()>,
    _watcher: RecommendedWatcher,
    task: JoinHandle<()>,
}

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

/// Watch `slot` recursively; ignores `.git` and any path component listed in `excludes`
/// (e.g. `target`, `node_modules`). Must be called inside a tokio runtime.
pub fn watch_slot(slot: &Path, excludes: &[String], debounce: Duration) -> Result<SlotWatcher> {
    let slot: PathBuf = std::fs::canonicalize(slot)?;
    let excludes = excludes.to_vec();
    let (raw_tx, mut raw_rx) = mpsc::unbounded_channel::<()>();
    let (tick_tx, tick_rx) = mpsc::channel::<()>(1);

    let slot_cb = slot.clone();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res {
            if matches!(ev.kind, notify::EventKind::Access(_)) {
                return;
            }
            if ev.paths.iter().any(|p| !ignored(&slot_cb, p, &excludes)) {
                let _ = raw_tx.send(());
            }
        }
    })?;
    watcher.watch(&slot, RecursiveMode::Recursive)?;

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
