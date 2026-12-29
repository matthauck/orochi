use crate::util::*;
use crate::{Result, Store, StoreError};
use orochi_core::{CloneState, Repo, RepoClone, RepoId, SlotId};
use sqlx::sqlite::SqliteRow;
use sqlx::Row;
use std::path::{Path, PathBuf};

fn repo_from_row(r: &SqliteRow) -> Result<Repo> {
    let created_at = parse_ts(&r.try_get::<String, _>("created_at")?)?;
    let clone_state: Option<String> = r.try_get("clone_state")?;
    let clone_error: Option<String> = r.try_get("clone_error")?;
    let clone = match clone_state.as_deref() {
        Some("cloning") => Some(CloneState::Cloning),
        Some("failed") => Some(CloneState::Failed),
        _ => None,
    }
    .map(|state| RepoClone {
        state,
        phase: None,
        message: None,
        percent: None,
        error: clone_error,
        started_at: created_at,
    });
    Ok(Repo {
        id: RepoId(r.try_get("id")?),
        name: r.try_get("name")?,
        full_name: r.try_get("full_name")?,
        root_path: PathBuf::from(r.try_get::<String, _>("root_path")?),
        bare_path: PathBuf::from(r.try_get::<String, _>("bare_path")?),
        remote_url: r.try_get("remote_url")?,
        default_branch: r.try_get("default_branch")?,
        forge_id: r.try_get("forge_id")?,
        pool_size: r.try_get::<i64, _>("pool_size")? as u32,
        created_at,
        clone,
    })
}

fn clone_state_str(s: CloneState) -> &'static str {
    match s {
        CloneState::Cloning => "cloning",
        CloneState::Failed => "failed",
    }
}

impl Store {
    /// Insert a repo. `Conflict` if the remote URL is already registered.
    pub async fn insert_repo(&self, repo: &Repo) -> Result<()> {
        let res = sqlx::query(
            "INSERT INTO repos (id,name,full_name,root_path,bare_path,remote_url,default_branch,forge_id,pool_size,created_at,clone_state,clone_error)
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
        )
        .bind(repo.id.as_str())
        .bind(&repo.name)
        .bind(&repo.full_name)
        .bind(repo.root_path.to_string_lossy().as_ref())
        .bind(repo.bare_path.to_string_lossy().as_ref())
        .bind(&repo.remote_url)
        .bind(&repo.default_branch)
        .bind(&repo.forge_id)
        .bind(repo.pool_size as i64)
        .bind(ts(&repo.created_at))
        .bind(repo.clone.as_ref().map(|c| clone_state_str(c.state)))
        .bind(repo.clone.as_ref().and_then(|c| c.error.clone()))
        .execute(&self.pool)
        .await;
        match res {
            Ok(_) => Ok(()),
            Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
                Err(StoreError::Conflict(format!(
                    "repo {} already registered",
                    orochi_core::redact_url_userinfo(&repo.remote_url)
                )))
            }
            Err(e) => Err(e.into()),
        }
    }

    pub async fn get_repo(&self, id: &RepoId) -> Result<Repo> {
        self.find_repo(id)
            .await?
            .ok_or_else(|| StoreError::NotFound(format!("repo {id}")))
    }

    pub async fn find_repo(&self, id: &RepoId) -> Result<Option<Repo>> {
        let row = sqlx::query("SELECT * FROM repos WHERE id = ?")
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(repo_from_row).transpose()
    }

    pub async fn find_repo_by_remote(&self, remote_url: &str) -> Result<Option<Repo>> {
        let row = sqlx::query("SELECT * FROM repos WHERE remote_url = ?")
            .bind(remote_url)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(repo_from_row).transpose()
    }

    /// All repos, oldest first.
    pub async fn list_repos(&self) -> Result<Vec<Repo>> {
        let rows = sqlx::query("SELECT * FROM repos ORDER BY created_at, id")
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(repo_from_row).collect()
    }

    pub async fn set_repo_pool_size(&self, id: &RepoId, pool_size: u32) -> Result<()> {
        let n = sqlx::query("UPDATE repos SET pool_size = ? WHERE id = ?")
            .bind(pool_size as i64)
            .bind(id.as_str())
            .execute(&self.pool)
            .await?
            .rows_affected();
        if n == 0 {
            return Err(StoreError::NotFound(format!("repo {id}")));
        }
        Ok(())
    }

    /// Set (or with `None` clear) the repo's persisted clone state and error.
    pub async fn set_repo_clone(&self, id: &RepoId, clone: Option<&RepoClone>) -> Result<()> {
        let n = sqlx::query("UPDATE repos SET clone_state = ?, clone_error = ? WHERE id = ?")
            .bind(clone.map(|c| clone_state_str(c.state)))
            .bind(clone.and_then(|c| c.error.clone()))
            .bind(id.as_str())
            .execute(&self.pool)
            .await?
            .rows_affected();
        if n == 0 {
            return Err(StoreError::NotFound(format!("repo {id}")));
        }
        Ok(())
    }

    /// A clone finished: record the real default branch and clear the clone state.
    pub async fn finish_repo_clone(&self, id: &RepoId, default_branch: &str) -> Result<()> {
        let n = sqlx::query(
            "UPDATE repos SET default_branch = ?, clone_state = NULL, clone_error = NULL WHERE id = ?",
        )
        .bind(default_branch)
        .bind(id.as_str())
        .execute(&self.pool)
        .await?
        .rows_affected();
        if n == 0 {
            return Err(StoreError::NotFound(format!("repo {id}")));
        }
        Ok(())
    }

    /// Delete a repo row (slots and tasks cascade; callers check for tasks first).
    pub async fn delete_repo(&self, id: &RepoId) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        let tasks: Vec<String> = sqlx::query_scalar("SELECT id FROM tasks WHERE repo_id = ?")
            .bind(id.as_str())
            .fetch_all(&mut *tx)
            .await?;
        for t in tasks {
            crate::task_delete::remember_sessions(&mut tx, &orochi_core::TaskId(t)).await?;
        }
        let n = sqlx::query("DELETE FROM repos WHERE id = ?")
            .bind(id.as_str())
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if n == 0 {
            return Err(StoreError::NotFound(format!("repo {id}")));
        }
        tx.commit().await?;
        Ok(())
    }

    /// The repo's remote changed: set its URL and names. PR links of its tasks that named the
    /// new `full_name` explicitly become links to the task's own repo; the others that are
    /// already such links follow by themselves. `Conflict` if another repo has the URL.
    pub async fn rename_repo(
        &self,
        id: &RepoId,
        remote_url: &str,
        name: &str,
        full_name: &str,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        let res =
            sqlx::query("UPDATE repos SET remote_url = ?, name = ?, full_name = ? WHERE id = ?")
                .bind(remote_url)
                .bind(name)
                .bind(full_name)
                .bind(id.as_str())
                .execute(&mut *tx)
                .await;
        let n = match res {
            Ok(r) => r.rows_affected(),
            Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
                return Err(StoreError::Conflict(format!(
                    "repo {} already registered",
                    orochi_core::redact_url_userinfo(remote_url)
                )))
            }
            Err(e) => return Err(e.into()),
        };
        if n == 0 {
            return Err(StoreError::NotFound(format!("repo {id}")));
        }
        for q in [
            "UPDATE tasks SET pr_repo = NULL WHERE repo_id = ? AND pr_repo = ? COLLATE NOCASE",
            "UPDATE task_branches SET pr_repo = NULL
             WHERE task_id IN (SELECT id FROM tasks WHERE repo_id = ?) AND pr_repo = ? COLLATE NOCASE",
        ] {
            sqlx::query(q)
                .bind(id.as_str())
                .bind(full_name)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// The repo moved on disk: set its `root_path` / `bare_path` and the `path` of the given
    /// slots, all in one transaction.
    pub async fn relocate_repo(
        &self,
        id: &RepoId,
        root_path: &Path,
        bare_path: &Path,
        slots: &[(SlotId, PathBuf)],
    ) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        let n = sqlx::query("UPDATE repos SET root_path = ?, bare_path = ? WHERE id = ?")
            .bind(root_path.to_string_lossy().as_ref())
            .bind(bare_path.to_string_lossy().as_ref())
            .bind(id.as_str())
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if n == 0 {
            return Err(StoreError::NotFound(format!("repo {id}")));
        }
        for (slot, path) in slots {
            sqlx::query("UPDATE slots SET path = ? WHERE id = ? AND repo_id = ?")
                .bind(path.to_string_lossy().as_ref())
                .bind(slot.as_str())
                .bind(id.as_str())
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Slots of the repo leased by a plain `claude` session (WorktreeCreate hook): `(slot name,
    /// claude session id)`.
    pub async fn external_slot_leases(&self, id: &RepoId) -> Result<Vec<(String, String)>> {
        let rows = sqlx::query(
            "SELECT name, leased_external FROM slots WHERE repo_id = ? AND leased_external IS NOT NULL ORDER BY name",
        )
        .bind(id.as_str())
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| Ok((r.try_get("name")?, r.try_get("leased_external")?)))
            .collect()
    }

    /// Whether any task (done or not) references the repo.
    pub async fn repo_has_tasks(&self, id: &RepoId) -> Result<bool> {
        let row = sqlx::query("SELECT 1 FROM tasks WHERE repo_id = ? LIMIT 1")
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.is_some())
    }
}
