//! Token discovery: explicit config, environment, then the `gh` CLI.

use crate::error::{ForgeError, Result};

/// Resolve a token for `host` using the real environment.
pub async fn resolve_token(host: &str, explicit: Option<&str>) -> Result<String> {
    resolve_token_with(host, explicit, |k| std::env::var(k).ok()).await
}

/// Resolve a token with an injectable environment lookup (for tests).
///
/// Order: explicit config token, `GH_TOKEN`/`GITHUB_TOKEN` (enterprise hosts try
/// `GH_ENTERPRISE_TOKEN`/`GITHUB_ENTERPRISE_TOKEN` first), then `gh auth token --hostname <host>`.
pub async fn resolve_token_with(
    host: &str,
    explicit: Option<&str>,
    env: impl Fn(&str) -> Option<String>,
) -> Result<String> {
    if let Some(t) = explicit.map(str::trim).filter(|t| !t.is_empty()) {
        return Ok(t.to_string());
    }
    let mut vars: Vec<&str> = Vec::new();
    if host != "github.com" {
        vars.extend(["GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"]);
    }
    vars.extend(["GH_TOKEN", "GITHUB_TOKEN"]);
    for v in vars {
        if let Some(t) = env(v)
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
        {
            return Ok(t);
        }
    }
    gh_auth_token(host).await
}

/// `gh auth token --hostname <host>`.
pub async fn gh_auth_token(host: &str) -> Result<String> {
    let out = tokio::process::Command::new("gh")
        .args(["auth", "token", "--hostname", host])
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| ForgeError::Auth(format!("could not run `gh auth token`: {e}")))?;
    if !out.status.success() {
        return Err(ForgeError::Auth(format!(
            "`gh auth token --hostname {host}` failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if t.is_empty() {
        return Err(ForgeError::Auth(format!(
            "`gh` returned no token for {host}"
        )));
    }
    Ok(t)
}

/// Default REST and GraphQL URLs for a host.
pub fn api_urls(host: &str) -> (String, String) {
    if host == "github.com" {
        (
            "https://api.github.com".into(),
            "https://api.github.com/graphql".into(),
        )
    } else {
        (
            format!("https://{host}/api/v3"),
            format!("https://{host}/api/graphql"),
        )
    }
}
