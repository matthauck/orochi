//! orochi-store: SQLite persistence (sqlx runtime query API, embedded migrations).
//!
//! `Store` is a cheap-to-clone handle around a `SqlitePool`; share it as
//! `Store` or `Arc<Store>`. Each area lives in its own module as `impl Store`.
//!
//! Conventions: ids are ULID strings, timestamps are RFC 3339 UTC TEXT with a
//! fixed nanosecond (lossless) format (so they sort lexicographically), enums are
//! snake_case TEXT, JSON payloads are TEXT.

mod audit;
mod branches;
mod comments;
mod inbox;
mod parent_hints;
mod permissions;
mod pr;
mod report;
mod repos;
mod rewind;
pub use rewind::HarnessSessionOwner;
mod rules;
mod sessions;
mod shell;
mod slots;
mod task_delete;
mod tasks;
mod transcript;
mod turns;
mod usage;
mod util;

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::SqlitePool;

pub use audit::AuditEntry;
pub use permissions::PermissionRecord;
pub use pr::{EtagRow, ForgeEventRow, ForgeState, PrFilter, PrRow, RecentForgeEvent};
pub use rules::NewFiring;
pub use task_delete::TaskRowCounts;
pub use tasks::{ArchivedFilter, NewTask, TaskFilter, TaskPatch, TaskTrust};
pub use usage::{DailyUsage, UsageReport};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
    #[error("migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("not found: {0}")]
    NotFound(String),
    /// State conflict, e.g. permission already resolved.
    #[error("conflict: {0}")]
    Conflict(String),
    /// Stored data could not be decoded (bad JSON / enum / timestamp).
    #[error("corrupt data: {0}")]
    Corrupt(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// Names a task's harness (given the latest session's, if any) and what it supports (see [`Store::set_capability_resolver`]).
pub type CapabilityResolver = std::sync::Arc<
    dyn Fn(&orochi_core::Task, Option<&str>) -> Option<(String, orochi_core::HarnessCapabilities)>
        + Send
        + Sync,
>;

/// Per task: the live auto-resume's generation and next check.
type LimitResumes =
    std::collections::HashMap<orochi_core::TaskId, (u64, Option<orochi_core::Timestamp>)>;

/// Handle to the database.
#[derive(Clone)]
pub struct Store {
    pub pool: SqlitePool,
    /// Config used to fill `TaskView::effective`; attached once by the daemon.
    settings_cfg: std::sync::Arc<std::sync::RwLock<Option<std::sync::Arc<orochi_core::Config>>>>,
    /// In-memory sub-work (subagents / background tasks) per task, served as `TaskView.activity`.
    /// Persisted to `task_subwork` by [`Store::save_subwork`]; reloaded at daemon start.
    subwork: std::sync::Arc<
        std::sync::Mutex<
            std::collections::HashMap<orochi_core::TaskId, orochi_core::SubWorkTracker>,
        >,
    >,
    /// In-memory "what the agent is blocked on" per task, served as `TaskView.waiting_on`.
    waiting_on:
        std::sync::Arc<std::sync::Mutex<std::collections::HashMap<orochi_core::TaskId, String>>>,
    /// In-memory start phase per task still being started, served as `TaskView.starting`.
    starting: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<orochi_core::TaskId, orochi_core::StartPhase>>,
    >,
    /// In-memory pending usage-limit auto-resumes: a generation (so a superseded or cancelled
    /// wait can tell) and the next check time (none before the first one and while the
    /// continue message is sent), served as `TaskView.limit_resume_at`.
    limit_resume: std::sync::Arc<std::sync::Mutex<LimitResumes>>,
    limit_resume_gen: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// An in-memory database lives only while a connection to it is open: this one is never
    /// used, so a pool connection that sqlx drops (a cancelled query) and reopens finds the
    /// same tables instead of a fresh empty database.
    _anchor: Option<std::sync::Arc<std::sync::Mutex<sqlx::SqliteConnection>>>,
    capability_resolver: std::sync::Arc<std::sync::RwLock<Option<CapabilityResolver>>>,
}

impl Store {
    /// Open (creating if needed) the database at `path`: WAL mode, foreign
    /// keys on, migrations applied.
    pub async fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(10));
        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(opts)
            .await?;
        Self::from_pool(pool).await
    }

    /// Attach the config used to resolve each task's effective permission mode / model /
    /// effort into [`orochi_core::event::TaskView`]. The latest call wins.
    pub fn set_settings_config(&self, cfg: orochi_core::Config) {
        if let Ok(mut g) = self.settings_cfg.write() {
            *g = Some(std::sync::Arc::new(cfg));
        }
    }

    /// Attach the function that names a task's harness and its capabilities (filled into
    /// every [`orochi_core::event::TaskView`]). The daemon sets it; without one the fields
    /// stay empty.
    pub fn set_capability_resolver(&self, f: CapabilityResolver) {
        if let Ok(mut g) = self.capability_resolver.write() {
            *g = Some(f);
        }
    }

    pub(crate) fn fill_capabilities(&self, view: &mut orochi_core::event::TaskView) {
        let f = self.capability_resolver.read().ok().and_then(|g| g.clone());
        // `view.harness` holds the latest session's harness (from SQL) while there is one.
        if let Some((name, caps)) = f.and_then(|f| f(&view.task, view.harness.as_deref())) {
            view.harness = Some(name);
            view.capabilities = Some(Box::new(caps));
        }
    }

    /// Run `f` on the task's sub-work tracker (created on demand).
    pub fn with_subwork<R>(
        &self,
        task_id: &orochi_core::TaskId,
        f: impl FnOnce(&mut orochi_core::SubWorkTracker) -> R,
    ) -> R {
        let mut g = self.subwork.lock().unwrap_or_else(|e| e.into_inner());
        f(g.entry(task_id.clone()).or_default())
    }

    /// Persist the task's sub-work tracker (call after `with_subwork` reports a change).
    pub async fn save_subwork(&self, task_id: &orochi_core::TaskId) -> Result<()> {
        let json = {
            let g = self.subwork.lock().unwrap_or_else(|e| e.into_inner());
            match g.get(task_id) {
                Some(t) => {
                    serde_json::to_string(t).map_err(|e| StoreError::Corrupt(e.to_string()))?
                }
                None => return Ok(()),
            }
        };
        sqlx::query(
            "INSERT INTO task_subwork (task_id, state, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(task_id) DO UPDATE SET state = excluded.state, updated_at = excluded.updated_at",
        )
        .bind(task_id.as_str())
        .bind(json)
        .bind(util::ts(&orochi_core::now()))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Load every persisted tracker into memory (daemon start); returns the task ids loaded.
    /// Rows that no longer parse are skipped.
    pub async fn load_subwork(&self) -> Result<Vec<orochi_core::TaskId>> {
        use sqlx::Row;
        let rows = sqlx::query("SELECT task_id, state FROM task_subwork")
            .fetch_all(&self.pool)
            .await?;
        let mut ids = Vec::new();
        let mut g = self.subwork.lock().unwrap_or_else(|e| e.into_inner());
        for r in rows {
            let id = orochi_core::TaskId(r.try_get::<String, _>("task_id")?);
            let state: String = r.try_get("state")?;
            match serde_json::from_str::<orochi_core::SubWorkTracker>(&state) {
                Ok(t) => {
                    g.insert(id.clone(), t);
                    ids.push(id);
                }
                Err(e) => tracing::warn!(task = %id, error = %e, "bad persisted sub-work state"),
            }
        }
        Ok(ids)
    }

    /// Ids of every task with a tracked sub-work entry in memory.
    pub fn subwork_task_ids(&self) -> Vec<orochi_core::TaskId> {
        let g = self.subwork.lock().unwrap_or_else(|e| e.into_inner());
        g.keys().cloned().collect()
    }

    /// Current sub-work of a task (empty when none).
    pub fn subwork_activity(&self, task_id: &orochi_core::TaskId) -> orochi_core::SubWorkActivity {
        let g = self.subwork.lock().unwrap_or_else(|e| e.into_inner());
        g.get(task_id).map(|t| t.snapshot()).unwrap_or_default()
    }

    /// Record (or with `None` clear) the start phase of a task.
    pub fn set_starting(
        &self,
        task_id: &orochi_core::TaskId,
        phase: Option<orochi_core::StartPhase>,
    ) {
        let mut g = self.starting.lock().unwrap_or_else(|e| e.into_inner());
        match phase {
            Some(p) => {
                g.insert(task_id.clone(), p);
            }
            None => {
                g.remove(task_id);
            }
        }
    }

    /// Record (or with `None` clear) what the task's running agent is blocked on.
    pub fn set_waiting_on(&self, task_id: &orochi_core::TaskId, what: Option<&str>) {
        let mut g = self.waiting_on.lock().unwrap_or_else(|e| e.into_inner());
        match what {
            Some(w) => {
                g.insert(task_id.clone(), w.to_string());
            }
            None => {
                g.remove(task_id);
            }
        }
    }

    pub fn waiting_on(&self, task_id: &orochi_core::TaskId) -> Option<String> {
        let g = self.waiting_on.lock().unwrap_or_else(|e| e.into_inner());
        g.get(task_id).cloned()
    }

    fn limit_resumes(&self) -> std::sync::MutexGuard<'_, LimitResumes> {
        self.limit_resume.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A new usage-limit auto-resume wait for the task, replacing any earlier one. Returns its
    /// generation, which stays live until the wait is cancelled, replaced or ended: a cancel
    /// that arrives at any point after this call reaches the wait.
    pub fn begin_limit_resume(&self, task_id: &orochi_core::TaskId) -> u64 {
        let gen = self
            .limit_resume_gen
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        let mut g = self.limit_resumes();
        let at = g.get(task_id).and_then(|(_, at)| *at);
        g.insert(task_id.clone(), (gen, at));
        gen
    }

    /// Set (or with `None` take off show) the wait's next check. False, and nothing changes,
    /// when it is no longer live.
    pub fn arm_limit_resume(
        &self,
        task_id: &orochi_core::TaskId,
        gen: u64,
        at: Option<orochi_core::Timestamp>,
    ) -> bool {
        match self.limit_resumes().get_mut(task_id) {
            Some(e) if e.0 == gen => {
                e.1 = at;
                true
            }
            _ => false,
        }
    }

    /// Whether the wait was neither cancelled nor replaced.
    pub fn limit_resume_live(&self, task_id: &orochi_core::TaskId, gen: u64) -> bool {
        self.limit_resumes()
            .get(task_id)
            .is_some_and(|e| e.0 == gen)
    }

    /// The wait is over: forget it, unless another one replaced it.
    pub fn end_limit_resume(&self, task_id: &orochi_core::TaskId, gen: u64) {
        let mut g = self.limit_resumes();
        if g.get(task_id).is_some_and(|e| e.0 == gen) {
            g.remove(task_id);
        }
    }

    /// Cancel the task's auto-resume. True if a check was pending.
    pub fn clear_limit_resume(&self, task_id: &orochi_core::TaskId) -> bool {
        self.limit_resumes()
            .remove(task_id)
            .is_some_and(|(_, at)| at.is_some())
    }

    /// The task's pending auto-resume: `(generation, next check)`.
    pub fn limit_resume(
        &self,
        task_id: &orochi_core::TaskId,
    ) -> Option<(u64, orochi_core::Timestamp)> {
        let (gen, at) = *self.limit_resumes().get(task_id)?;
        Some((gen, at?))
    }

    /// The task's current start phase, if it is still starting.
    pub fn starting_phase(&self, task_id: &orochi_core::TaskId) -> Option<orochi_core::StartPhase> {
        let g = self.starting.lock().unwrap_or_else(|e| e.into_inner());
        g.get(task_id).copied()
    }

    pub(crate) fn settings_config(&self) -> Option<std::sync::Arc<orochi_core::Config>> {
        self.settings_cfg.read().ok().and_then(|g| g.clone())
    }

    /// Private in-memory database (single pool connection) for tests. A named shared-cache
    /// database kept alive by an idle anchor connection, so it survives the pool replacing its
    /// connection (sqlx closes one whose query was cancelled).
    pub async fn open_in_memory() -> Result<Self> {
        use sqlx::Connection;
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let url = format!(
            "sqlite:file:orochi-mem-{}-{n}?mode=memory&cache=shared",
            std::process::id()
        );
        let opts = SqliteConnectOptions::from_str(&url)?.foreign_keys(true);
        let anchor = sqlx::SqliteConnection::connect_with(&opts).await?;
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .min_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(opts)
            .await?;
        let mut store = Self::from_pool(pool).await?;
        store._anchor = Some(std::sync::Arc::new(std::sync::Mutex::new(anchor)));
        Ok(store)
    }

    async fn from_pool(pool: SqlitePool) -> Result<Self> {
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(Self {
            pool,
            settings_cfg: Default::default(),
            subwork: Default::default(),
            capability_resolver: Default::default(),
            starting: Default::default(),
            waiting_on: Default::default(),
            limit_resume: Default::default(),
            limit_resume_gen: Default::default(),
            _anchor: None,
        })
    }
}

#[cfg(test)]
mod tests;
