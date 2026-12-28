//! Remote URL parsing into `<host>/<owner>/<repo>`.

use crate::error::{GitError, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSpec {
    pub host: String,
    /// May contain `/` for nested groups (GitLab subgroups).
    pub owner: String,
    pub repo: String,
}

impl RemoteSpec {
    /// `<host>/<owner>/<repo>` relative path.
    pub fn rel_path(&self) -> PathBuf {
        let mut p = PathBuf::from(&self.host);
        for seg in self.owner.split('/') {
            p.push(seg);
        }
        p.push(&self.repo);
        p
    }

    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }
}

fn clean_segment(seg: &str, url: &str) -> Result<String> {
    let seg: String = seg
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if seg.is_empty() || seg == "." || seg == ".." {
        return Err(GitError::InvalidUrl(url.to_string()));
    }
    Ok(seg)
}

fn from_host_and_path(host: &str, path: &str, url: &str) -> Result<RemoteSpec> {
    let host = host.rsplit('@').next().unwrap_or(host); // strip userinfo
    let host = host.split(':').next().unwrap_or(host); // strip port
    let host = clean_segment(&host.to_ascii_lowercase(), url)?;
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() < 2 {
        return Err(GitError::InvalidUrl(url.to_string()));
    }
    let (repo, owners) = segs
        .split_last()
        .ok_or_else(|| GitError::InvalidUrl(url.into()))?;
    let owners: Result<Vec<String>> = owners.iter().map(|s| clean_segment(s, url)).collect();
    Ok(RemoteSpec {
        host,
        owner: owners?.join("/"),
        repo: clean_segment(repo, url)?,
    })
}

/// Parse https/ssh/scp-style/file URLs and local paths.
///
/// Local paths and `file://` URLs map to host `local`, owner = parent directory name.
pub fn parse_remote_url(url: &str) -> Result<RemoteSpec> {
    let url = url.trim();
    // The error is shown to clients and logged: never with the URL's credentials.
    parse(url).map_err(|_| GitError::InvalidUrl(orochi_core::redact_url_userinfo(url)))
}

fn parse(url: &str) -> Result<RemoteSpec> {
    if url.is_empty() {
        return Err(GitError::InvalidUrl(url.to_string()));
    }
    if let Some(rest) = url.strip_prefix("file://") {
        return local(rest, url);
    }
    if let Some((_, rest)) = url.split_once("://") {
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        return from_host_and_path(authority, path, url);
    }
    if url.starts_with('/') || url.starts_with('.') || url.starts_with('~') {
        return local(url, url);
    }
    // scp-like: [user@]host:path
    if let Some((host, path)) = url.split_once(':') {
        if !host.contains('/') {
            return from_host_and_path(host, path, url);
        }
    }
    Err(GitError::InvalidUrl(url.to_string()))
}

fn local(path: &str, url: &str) -> Result<RemoteSpec> {
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let p = std::path::Path::new(path);
    let repo = p
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| GitError::InvalidUrl(url.to_string()))?;
    let owner = p
        .parent()
        .and_then(|s| s.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("local");
    Ok(RemoteSpec {
        host: "local".into(),
        owner: clean_segment(owner, url)?,
        repo: clean_segment(repo, url)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(u: &str) -> (String, String, String) {
        let s = parse_remote_url(u).unwrap();
        (s.host, s.owner, s.repo)
    }

    #[test]
    fn forms() {
        let want = (
            "github.com".to_string(),
            "mhauck".to_string(),
            "orochi".to_string(),
        );
        assert_eq!(p("https://github.com/mhauck/orochi.git"), want);
        assert_eq!(p("https://github.com/mhauck/orochi"), want);
        assert_eq!(p("https://user:tok@github.com/mhauck/orochi.git/"), want);
        assert_eq!(p("git@github.com:mhauck/orochi.git"), want);
        assert_eq!(p("ssh://git@github.com:2222/mhauck/orochi.git"), want);
        assert_eq!(p("github.com:mhauck/orochi"), want);
    }

    #[test]
    fn nested_and_local() {
        assert_eq!(
            p("git@gitlab.example.com:a/b/c.git"),
            ("gitlab.example.com".into(), "a/b".into(), "c".into())
        );
        assert_eq!(
            p("file:///tmp/x/proj"),
            ("local".into(), "x".into(), "proj".into())
        );
        assert_eq!(
            p("/tmp/x/proj.git"),
            ("local".into(), "x".into(), "proj".into())
        );
    }

    #[test]
    fn rejects() {
        assert!(parse_remote_url("").is_err());
        assert!(parse_remote_url("https://github.com/onlyone").is_err());
        assert!(parse_remote_url("https://github.com/../x").is_err());
    }
}
