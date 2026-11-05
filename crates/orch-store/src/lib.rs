//! orch-store: SQLite persistence (sqlx runtime query API, embedded migrations).
//!
//! Stub: the store agent implements `Store` and adds `migrations/` (use
//! `sqlx::migrate!("./migrations")`).

use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
    #[error("not found: {0}")]
    NotFound(String),
}

/// Handle to the database.
#[derive(Clone)]
pub struct Store {
    pub pool: sqlx::SqlitePool,
}

impl Store {
    /// Open (creating if needed) the database at `path`. TODO: WAL + migrations.
    pub async fn open(_path: &Path) -> Result<Self, StoreError> {
        Err(StoreError::NotFound("Store::open not implemented".into()))
    }
}
