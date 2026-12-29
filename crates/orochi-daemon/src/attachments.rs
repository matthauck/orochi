//! File attachments for user messages, stored on disk under `<data_dir>/attachments/<task>/`.
//!
//! An upload is stored as `<id>/<name>` (the original, sanitized file name, so the path the
//! agent reads is meaningful) with its metadata in `<id>.json`. Images from before named uploads
//! are `<id>.<ext>` with no metadata file (the extension carries the media type); they are still
//! found. PNG/JPEG/GIF/WebP images are sent to claude inline; every other file is referenced by
//! path (see `orochi_harness::is_inline_image`).

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use orochi_core::{AttachmentRef, TaskId};
use orochi_harness::{is_inline_image, Attachment};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Largest accepted inline image (they travel base64 in the message).
pub const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
/// Largest accepted upload of any other file (the agent reads it from disk).
pub const MAX_ATTACHMENT_BYTES: usize = 50 * 1024 * 1024;

/// Most bytes one task's uploads may hold (and, together, the uploads waiting for a new task).
pub const MAX_TASK_ATTACHMENTS_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Uploads are refused when they would leave less than this free on the data directory's disk.
pub const MIN_FREE_BYTES: u64 = 1024 * 1024 * 1024;

/// Legacy image layout: `<id>.<ext>`.
const LEGACY_TYPES: &[(&str, &str)] = &[
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/gif", "gif"),
    ("image/webp", "webp"),
];

/// Media types guessed from the file extension when the client sends none (browsers leave
/// `File.type` empty for e.g. `.md`) or a generic `application/octet-stream`.
const EXT_TYPES: &[(&str, &str)] = &[
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("svg", "image/svg+xml"),
    ("pdf", "application/pdf"),
    ("txt", "text/plain"),
    ("log", "text/plain"),
    ("md", "text/markdown"),
    ("markdown", "text/markdown"),
    ("csv", "text/csv"),
    ("tsv", "text/tab-separated-values"),
    ("html", "text/html"),
    ("htm", "text/html"),
    ("json", "application/json"),
    ("xml", "application/xml"),
    ("yaml", "application/yaml"),
    ("yml", "application/yaml"),
    ("toml", "application/toml"),
    ("zip", "application/zip"),
    (
        "docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ),
    (
        "xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ),
];

const OCTET: &str = "application/octet-stream";

/// `<id>.json` next to a named upload.
#[derive(Serialize, Deserialize)]
struct Meta {
    media_type: String,
    /// Sanitized original name; `None` for unnamed uploads (pasted images).
    #[serde(default)]
    name: Option<String>,
    /// File name inside `<id>/`.
    file: String,
}

/// Lower-cased media type without parameters (`image/PNG; x=y` -> `image/png`).
pub fn normalize_media_type(ct: &str) -> String {
    ct.split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

/// `type/subtype` made of token characters.
fn plausible_media_type(m: &str) -> bool {
    let tok = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "!#$&-^_.+".contains(c))
    };
    matches!(m.split_once('/'), Some((a, b)) if tok(a) && tok(b))
}

fn type_for_ext(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    EXT_TYPES.iter().find(|(e, _)| *e == ext).map(|(_, m)| *m)
}

/// The media type to store: the sent one, or (when it is missing, malformed or
/// `application/octet-stream`) one guessed from the name, else `application/octet-stream`.
pub fn resolve_media_type(content_type: &str, name: Option<&str>) -> String {
    let m = normalize_media_type(content_type);
    if plausible_media_type(&m) && m != OCTET {
        return m;
    }
    name.and_then(type_for_ext).unwrap_or(OCTET).to_string()
}

/// A safe single path component from a client-supplied file name: the last path segment,
/// without control characters or leading dots, at most 120 characters. `None` if nothing
/// usable is left.
pub fn sanitize_name(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .trim_start_matches('.')
        .trim()
        .to_string();
    if cleaned.is_empty() {
        return None;
    }
    if cleaned.chars().count() <= 120 {
        return Some(cleaned);
    }
    // Keep the extension when shortening.
    let (stem, ext) = match cleaned.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && e.chars().count() <= 10 => (s, format!(".{e}")),
        _ => (cleaned.as_str(), String::new()),
    };
    let keep = 120 - ext.chars().count();
    Some(stem.chars().take(keep).collect::<String>() + &ext)
}

/// File name used on disk for an upload without a usable name.
fn default_file_name(media_type: &str) -> String {
    let ext = EXT_TYPES
        .iter()
        .find(|(_, m)| *m == media_type)
        .map(|(e, _)| *e);
    let stem = if media_type.starts_with("image/") {
        "image"
    } else {
        "attachment"
    };
    match ext {
        Some(e) => format!("{stem}.{e}"),
        None => stem.to_string(),
    }
}

/// Why an upload of `new` bytes is refused, given the `held` bytes already stored beside it
/// and the `free` bytes on the disk (`None`: unknown).
fn refuse_upload(new: u64, held: u64, free: Option<u64>) -> Option<String> {
    let gb = |b: u64| b / (1024 * 1024 * 1024);
    if held.saturating_add(new) > MAX_TASK_ATTACHMENTS_BYTES {
        return Some(format!(
            "attachments are limited to {} GB per task; start another task for more files",
            gb(MAX_TASK_ATTACHMENTS_BYTES)
        ));
    }
    free.is_some_and(|f| f.saturating_sub(new) < MIN_FREE_BYTES)
        .then(|| {
            format!(
                "the disk holding orochi's data has less than {} GB free; free some space first",
                gb(MIN_FREE_BYTES)
            )
        })
}

/// Bytes of the files under `dir` (0 when it does not exist). Symlinks are not followed.
fn bytes_under(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => bytes_under(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

/// Free space on the disk holding `dir` (or its nearest existing ancestor).
#[allow(clippy::unnecessary_cast, clippy::useless_conversion)] // the field types vary by OS
fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let dir = dir.ancestors().find(|a| a.exists())?;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: statvfs reads a NUL-terminated path and writes one `statvfs`, read only when it
    // reports success.
    let s = unsafe {
        if libc::statvfs(path.as_ptr(), s.as_mut_ptr()) != 0 {
            return None;
        }
        s.assume_init()
    };
    Some((s.f_bavail as u64).saturating_mul(s.f_frsize as u64))
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.chars().all(|c| c.is_ascii_alphanumeric())
}

impl AppState {
    /// `<data_dir>/attachments/<task>`: where a task's uploads live (an `--add-dir` of its
    /// sessions, so the agent can read attached files without asking).
    pub(crate) fn attachment_dir(&self, task_id: &TaskId) -> PathBuf {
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

    /// Retention: remove the attachment files of tasks archived longer ago than
    /// `attachment_retention_days` (0 = never). Returns how many tasks lost files.
    pub async fn prune_archived_attachments(&self) -> usize {
        let days = self.config().attachment_retention_days;
        if days == 0 {
            return 0;
        }
        let cutoff = orochi_core::now() - chrono::Duration::days(i64::from(days));
        let tasks = match self
            .store
            .list_tasks(&orochi_store::TaskFilter {
                archived: orochi_store::ArchivedFilter::Only,
                ..Default::default()
            })
            .await
        {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(error = %e, "attachment retention: list tasks failed");
                return 0;
            }
        };
        let mut n = 0;
        for t in tasks {
            if t.archived_at.is_none_or(|a| a > cutoff) {
                continue;
            }
            if tokio::fs::metadata(self.attachment_dir(&t.id))
                .await
                .is_ok()
            {
                self.delete_task_attachments(&t.id).await;
                n += 1;
            }
        }
        n
    }

    /// Store an uploaded file for a task. `name` is the client's file name (optional).
    pub async fn save_attachment(
        &self,
        task_id: &TaskId,
        content_type: &str,
        name: Option<&str>,
        bytes: &[u8],
    ) -> ApiResult<AttachmentRef> {
        self.store.get_task(task_id).await?;
        Self::store_upload(&self.attachment_dir(task_id), content_type, name, bytes).await
    }

    /// Where uploads for tasks that do not exist yet wait (task ids never start with `_`).
    fn new_attachment_dir(&self) -> PathBuf {
        self.info.data_dir.join("attachments").join("_new")
    }

    /// Store an uploaded file for a task about to be created ([`crate::CreateTask`]).
    pub async fn save_new_attachment(
        &self,
        content_type: &str,
        name: Option<&str>,
        bytes: &[u8],
    ) -> ApiResult<AttachmentRef> {
        Self::store_upload(&self.new_attachment_dir(), content_type, name, bytes).await
    }

    /// `400` unless every one of `ids` waits in [`Self::new_attachment_dir`].
    pub(crate) async fn check_new_attachments(&self, ids: &[String]) -> ApiResult<()> {
        for id in ids {
            Self::find_in(&self.new_attachment_dir(), id)
                .await
                .map_err(|_| ApiError::BadRequest(format!("unknown attachment {id:?}")))?;
        }
        Ok(())
    }

    /// Move waiting uploads to the task they were made for. One that cannot be moved is left out.
    pub(crate) async fn adopt_new_attachments(
        &self,
        task_id: &TaskId,
        ids: &[String],
    ) -> Vec<AttachmentRef> {
        let (from, to) = (self.new_attachment_dir(), self.attachment_dir(task_id));
        let mut refs = Vec::with_capacity(ids.len());
        for id in ids {
            let moved = async {
                let (r, _) = Self::find_in(&from, id).await?;
                tokio::fs::create_dir_all(&to)
                    .await
                    .map_err(ApiError::internal)?;
                for name in [id.clone(), format!("{id}.json")] {
                    tokio::fs::rename(from.join(&name), to.join(&name))
                        .await
                        .map_err(ApiError::internal)?;
                }
                Ok::<_, ApiError>(r)
            };
            match moved.await {
                Ok(r) => refs.push(r),
                Err(e) => {
                    tracing::warn!(%task_id, %id, error = %e, "attaching a file to a new task failed")
                }
            }
        }
        refs
    }

    /// Hourly: remove uploads whose task was not created within a day.
    pub async fn prune_new_attachments(&self) {
        let Ok(mut entries) = tokio::fs::read_dir(self.new_attachment_dir()).await else {
            return;
        };
        while let Ok(Some(e)) = entries.next_entry().await {
            let old = e.metadata().await.is_ok_and(|m| {
                m.modified()
                    .is_ok_and(|t| t.elapsed().is_ok_and(|a| a.as_secs() > 86_400))
            });
            if !old {
                continue;
            }
            let r = match e.file_type().await {
                Ok(t) if t.is_dir() => tokio::fs::remove_dir_all(e.path()).await,
                _ => tokio::fs::remove_file(e.path()).await,
            };
            if let Err(err) = r {
                tracing::warn!(path = %e.path().display(), error = %err, "removing an unused upload failed");
            }
        }
    }

    async fn store_upload(
        dir: &Path,
        content_type: &str,
        name: Option<&str>,
        bytes: &[u8],
    ) -> ApiResult<AttachmentRef> {
        let name = name.and_then(sanitize_name);
        let media_type = resolve_media_type(content_type, name.as_deref());
        if bytes.is_empty() {
            return Err(ApiError::BadRequest("empty attachment".into()));
        }
        let limit = if is_inline_image(&media_type) {
            MAX_IMAGE_BYTES
        } else {
            MAX_ATTACHMENT_BYTES
        };
        if bytes.len() > limit {
            return Err(ApiError::BadRequest(format!(
                "attachment too large (max {} MB for {})",
                limit / 1024 / 1024,
                if limit == MAX_IMAGE_BYTES {
                    "images"
                } else {
                    "files"
                }
            )));
        }
        let held_dir = dir.to_path_buf();
        let (held, free) =
            tokio::task::spawn_blocking(move || (bytes_under(&held_dir), free_bytes(&held_dir)))
                .await
                .map_err(ApiError::internal)?;
        if let Some(why) = refuse_upload(bytes.len() as u64, held, free) {
            return Err(ApiError::Conflict(why));
        }
        let id = ulid::Ulid::generate().to_string();
        let file = name
            .clone()
            .unwrap_or_else(|| default_file_name(&media_type));
        let file_dir = dir.join(&id);
        tokio::fs::create_dir_all(&file_dir)
            .await
            .map_err(ApiError::internal)?;
        tokio::fs::write(file_dir.join(&file), bytes)
            .await
            .map_err(ApiError::internal)?;
        let meta = Meta {
            media_type: media_type.clone(),
            name: name.clone(),
            file,
        };
        let json = serde_json::to_vec(&meta).map_err(ApiError::internal)?;
        tokio::fs::write(dir.join(format!("{id}.json")), json)
            .await
            .map_err(ApiError::internal)?;
        Ok(AttachmentRef {
            id,
            media_type,
            size: bytes.len() as u64,
            name,
        })
    }

    /// Look up a stored attachment: its ref and absolute path.
    pub async fn find_attachment(
        &self,
        task_id: &TaskId,
        id: &str,
    ) -> ApiResult<(AttachmentRef, PathBuf)> {
        Self::find_in(&self.attachment_dir(task_id), id).await
    }

    async fn find_in(dir: &Path, id: &str) -> ApiResult<(AttachmentRef, PathBuf)> {
        let not_found = || ApiError::NotFound("attachment not found".into());
        if !valid_id(id) {
            return Err(not_found());
        }
        if let Ok(raw) = tokio::fs::read(dir.join(format!("{id}.json"))).await {
            let meta: Meta = serde_json::from_slice(&raw).map_err(|_| not_found())?;
            // The stored name came from `sanitize_name`/`default_file_name`; re-check anyway.
            if sanitize_name(&meta.file).as_deref() != Some(meta.file.as_str()) {
                return Err(not_found());
            }
            let path = dir.join(id).join(&meta.file);
            let len = tokio::fs::metadata(&path)
                .await
                .ok()
                .filter(|m| m.is_file())
                .ok_or_else(not_found)?
                .len();
            return Ok((
                AttachmentRef {
                    id: id.to_string(),
                    media_type: meta.media_type,
                    size: len,
                    name: meta.name,
                },
                path,
            ));
        }
        for (media_type, ext) in LEGACY_TYPES {
            let path = dir.join(format!("{id}.{ext}"));
            if let Ok(meta) = tokio::fs::metadata(&path).await {
                if meta.is_file() {
                    return Ok((
                        AttachmentRef {
                            id: id.to_string(),
                            media_type: (*media_type).to_string(),
                            size: meta.len(),
                            name: None,
                        },
                        path,
                    ));
                }
            }
        }
        Err(not_found())
    }

    /// Ref and bytes of an attachment (`GET .../attachments/:id`).
    pub async fn read_attachment(
        &self,
        task_id: &TaskId,
        id: &str,
    ) -> ApiResult<(AttachmentRef, Vec<u8>)> {
        self.store.get_task(task_id).await?;
        let (r, path) = self.find_attachment(task_id, id).await?;
        let bytes = tokio::fs::read(path).await.map_err(ApiError::internal)?;
        Ok((r, bytes))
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
    fn uploads_are_refused_over_the_task_limit_or_on_a_full_disk() {
        let max = MAX_TASK_ATTACHMENTS_BYTES;
        let roomy = Some(MIN_FREE_BYTES * 100);
        assert_eq!(refuse_upload(10, max - 10, roomy), None);
        assert!(refuse_upload(11, max - 10, roomy).is_some());
        assert_eq!(refuse_upload(10, 0, Some(MIN_FREE_BYTES + 10)), None);
        assert!(refuse_upload(10, 0, Some(MIN_FREE_BYTES + 9)).is_some());
        // An unknown amount of free space refuses nothing.
        assert_eq!(refuse_upload(10, 0, None), None);
        assert!(free_bytes(Path::new("/does/not/exist")).is_some_and(|f| f > 0));
    }

    #[test]
    fn media_types() {
        assert_eq!(normalize_media_type("Image/PNG; charset=x"), "image/png");
        assert_eq!(resolve_media_type("image/png", None), "image/png");
        assert_eq!(resolve_media_type("", Some("Spec.PDF")), "application/pdf");
        assert_eq!(
            resolve_media_type("application/octet-stream", Some("notes.md")),
            "text/markdown"
        );
        assert_eq!(resolve_media_type("", Some("blob")), OCTET);
        assert_eq!(resolve_media_type("garbage", None), OCTET);
        assert_eq!(
            resolve_media_type("application/x-custom", Some("a.pdf")),
            "application/x-custom"
        );
        assert_eq!(default_file_name("image/png"), "image.png");
        assert_eq!(default_file_name(OCTET), "attachment");
        assert!(valid_id("01J0ABC") && !valid_id("../x") && !valid_id(""));
    }

    #[test]
    fn names_are_single_safe_components() {
        assert_eq!(sanitize_name("report.pdf").as_deref(), Some("report.pdf"));
        assert_eq!(sanitize_name("../../etc/passwd").as_deref(), Some("passwd"));
        assert_eq!(sanitize_name("C:\\x\\y.txt").as_deref(), Some("y.txt"));
        assert_eq!(sanitize_name(".env").as_deref(), Some("env"));
        assert_eq!(sanitize_name("..").as_deref(), None);
        assert_eq!(sanitize_name("  ").as_deref(), None);
        assert_eq!(sanitize_name("a\nb.md").as_deref(), Some("ab.md"));
        let long = format!("{}.pdf", "x".repeat(300));
        let s = sanitize_name(&long).unwrap();
        assert_eq!(s.chars().count(), 120);
        assert!(s.ends_with(".pdf"));
    }
}
