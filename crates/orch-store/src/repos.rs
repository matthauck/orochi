use crate::util::*;
use crate::{Result, Store, StoreError};
use orch_core::{Repo, RepoId};
use sqlx::sqlite::SqliteRow;
use sqlx::Row;
use std::path::PathBuf;

fn repo_from_row(r: &SqliteRow) -> Result<Repo> {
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
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
    })
}

impl Store {
    /// Insert a repo. `Conflict` if the remote URL is already registered.
    pub async fn insert_repo(&self, repo: &Repo) -> Result<()> {
        let res = sqlx::query(
            "INSERT INTO repos (id,name,full_name,root_path,bare_path,remote_url,default_branch,forge_id,pool_size,created_at)
             VALUES (?,?,?,?,?,?,?,?,?,?)",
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
        .execute(&self.pool)
        .await;
        match res {
            Ok(_) => Ok(()),
            Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Err(StoreError::Conflict(
                format!("repo {} already registered", repo.remote_url),
            )),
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
}
