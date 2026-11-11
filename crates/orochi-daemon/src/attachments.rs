//! Image attachments for user messages: stored on disk under `<data_dir>/attachments/<task>/`,
//! one file per upload named `<id>.<ext>` (the extension carries the media type).

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use orochi_core::{AttachmentRef, TaskId};
use orochi_harness::Attachment;
use std::path::PathBuf;

/// Largest accepted upload.
pub const MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;

const TYPES: &[(&str, &str)] = &[
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/gif", "gif"),
    ("image/webp", "webp"),
];

fn ext_for(media_type: &str) -> Option<&'static str> {
    TYPES
        .iter()
        .find(|(m, _)| *m == media_type)
        .map(|(_, e)| *e)
}

/// Lower-cased media type without parameters (`image/PNG; x=y` -> `image/png`).
pub fn normalize_media_type(ct: &str) -> String {
    ct.split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.chars().all(|c| c.is_ascii_alphanumeric())
}

impl AppState {
    fn attachment_dir(&self, task_id: &TaskId) -> PathBuf {
        self.info
            .data_dir
            .join("attachments")
            .join(task_id.as_str())
    }

    /// Remove every stored attachment of a task (best effort; a missing dir is fine).
    pub async fn delete_task_attachments(&self, task_id: &TaskId) {
        let dir = self.attachment_dir(task_id);
        if let Err(e) = tokio::fs::remove_dir_all(&dir).await {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(task = %task_id, error = %e, "could not remove task attachments");
            }
        }
    }

    /// Store an uploaded image for a task.
    pub async fn save_attachment(
        &self,
        task_id: &TaskId,
        content_type: &str,
        bytes: &[u8],
    ) -> ApiResult<AttachmentRef> {
        self.store.get_task(task_id).await?;
        let media_type = normalize_media_type(content_type);
        if !media_type.starts_with("image/") {
            return Err(ApiError::BadRequest(
                "Content-Type must be an image type (png, jpeg, gif or webp)".into(),
            ));
        }
        let Some(ext) = ext_for(&media_type) else {
            return Err(ApiError::BadRequest(format!(
                "unsupported image type {media_type:?} (png, jpeg, gif or webp)"
            )));
        };
        if bytes.is_empty() {
            return Err(ApiError::BadRequest("empty attachment".into()));
        }
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err(ApiError::BadRequest(format!(
                "attachment too large (max {} MB)",
                MAX_ATTACHMENT_BYTES / 1024 / 1024
            )));
        }
        let id = ulid::Ulid::new().to_string();
        let dir = self.attachment_dir(task_id);
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(ApiError::internal)?;
        tokio::fs::write(dir.join(format!("{id}.{ext}")), bytes)
            .await
            .map_err(ApiError::internal)?;
        Ok(AttachmentRef {
            id,
            media_type,
            size: bytes.len() as u64,
        })
    }

    /// Look up a stored attachment: its ref and absolute path.
    pub async fn find_attachment(
        &self,
        task_id: &TaskId,
        id: &str,
    ) -> ApiResult<(AttachmentRef, PathBuf)> {
        let not_found = || ApiError::NotFound("attachment not found".into());
        if !valid_id(id) {
            return Err(not_found());
        }
        let dir = self.attachment_dir(task_id);
        for (media_type, ext) in TYPES {
            let path = dir.join(format!("{id}.{ext}"));
            if let Ok(meta) = tokio::fs::metadata(&path).await {
                if meta.is_file() {
                    return Ok((
                        AttachmentRef {
                            id: id.to_string(),
                            media_type: (*media_type).to_string(),
                            size: meta.len(),
                        },
                        path,
                    ));
                }
            }
        }
        Err(not_found())
    }

    /// Bytes and content type of an attachment (`GET .../attachments/:id`).
    pub async fn read_attachment(
        &self,
        task_id: &TaskId,
        id: &str,
    ) -> ApiResult<(String, Vec<u8>)> {
        self.store.get_task(task_id).await?;
        let (r, path) = self.find_attachment(task_id, id).await?;
        let bytes = tokio::fs::read(path).await.map_err(ApiError::internal)?;
        Ok((r.media_type, bytes))
    }

    /// Resolve attachment ids sent with a message to refs plus harness attachments.
    pub(crate) async fn resolve_attachments(
        &self,
        task_id: &TaskId,
        ids: &[String],
    ) -> ApiResult<(Vec<AttachmentRef>, Vec<Attachment>)> {
        let mut refs = Vec::with_capacity(ids.len());
        let mut files = Vec::with_capacity(ids.len());
        for id in ids {
            let (r, path) = self.find_attachment(task_id, id).await.map_err(|_| {
                ApiError::BadRequest(format!("unknown attachment {id:?} for this task"))
            })?;
            files.push(Attachment {
                media_type: r.media_type.clone(),
                path,
            });
            refs.push(r);
        }
        Ok((refs, files))
    }

    /// Harness attachments of already-stored refs (missing files are skipped with a warning).
    pub(crate) async fn files_for_refs(
        &self,
        task_id: &TaskId,
        refs: &[AttachmentRef],
    ) -> Vec<Attachment> {
        let mut files = Vec::with_capacity(refs.len());
        for r in refs {
            match self.find_attachment(task_id, &r.id).await {
                Ok((r, path)) => files.push(Attachment {
                    media_type: r.media_type,
                    path,
                }),
                Err(_) => tracing::warn!(%task_id, id = %r.id, "attachment file missing"),
            }
        }
        files
    }

    /// Attachments of the held user messages at `seqs`, concatenated in order.
    pub(crate) async fn held_attachments(&self, task_id: &TaskId, seqs: &[u64]) -> Vec<Attachment> {
        let mut out = Vec::new();
        for seq in seqs {
            if let Ok(Some(e)) = self.store.get_transcript_entry(task_id, *seq).await {
                if let orochi_core::TranscriptKind::UserMessage { attachments, .. } = e.kind {
                    out.extend(self.files_for_refs(task_id, &attachments).await);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_types() {
        assert_eq!(normalize_media_type("Image/PNG; charset=x"), "image/png");
        assert_eq!(ext_for("image/jpeg"), Some("jpg"));
        assert_eq!(ext_for("image/svg+xml"), None);
        assert!(valid_id("01J0ABC") && !valid_id("../x") && !valid_id(""));
    }
}
