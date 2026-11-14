//! `orochi session new|list|revoke`: client sessions on the daemon (`/api/client-sessions`).

use anyhow::{bail, Context};
use orochi_daemon::client::DaemonClient;
use serde_json::{json, Value};

const TOO_OLD: &str = "the daemon is too old for client sessions; update it";

/// Client names: `^[A-Za-z0-9._@-]{1,64}$` (the daemon checks too).
pub fn valid_client(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '@' | '-'))
}

fn check_client(name: &str) -> anyhow::Result<()> {
    if !valid_client(name) {
        bail!("invalid client name {name:?}: use 1-64 characters from A-Z a-z 0-9 . _ @ -");
    }
    Ok(())
}

/// Turn a non-2xx answer into an error (404 on the collection route: an old daemon).
fn check(status: u16, v: &Value, collection: bool) -> anyhow::Result<()> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    if status == 404 && collection {
        bail!(TOO_OLD);
    }
    let msg = v
        .pointer("/error/message")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("HTTP {status}"));
    bail!("{msg} (HTTP {status})");
}

/// `session new`: print the token as the last stdout line (or the 201 object with `--json`).
pub async fn new(
    client: &DaemonClient,
    name: &str,
    scope: &str,
    as_json: bool,
) -> anyhow::Result<()> {
    check_client(name)?;
    let (status, v) = client
        .request(
            "POST",
            "/api/client-sessions",
            Some(json!({"client": name, "scope": scope})),
            None,
        )
        .await?;
    check(status, &v, true)?;
    if as_json {
        println!("{v}");
        return Ok(());
    }
    let token = v
        .get("token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .context("the daemon returned no token")?;
    println!(
        "session {} for {name} ({scope})",
        v.get("id").and_then(Value::as_str).unwrap_or("?")
    );
    println!("{token}");
    Ok(())
}

/// One line per session: id, client, scope, created, last seen.
pub fn format_list(v: &Value) -> String {
    let rows = v.as_array().map(Vec::as_slice).unwrap_or_default();
    if rows.is_empty() {
        return "no client sessions".to_string();
    }
    let f = |r: &Value, k: &str| r.get(k).and_then(Value::as_str).unwrap_or("-").to_string();
    let mut out = format!(
        "{:<28} {:<20} {:<7} {:<20} {}\n",
        "ID", "CLIENT", "SCOPE", "CREATED", "LAST SEEN"
    );
    for r in rows {
        out.push_str(&format!(
            "{:<28} {:<20} {:<7} {:<20} {}\n",
            f(r, "id"),
            f(r, "client"),
            f(r, "scope"),
            f(r, "created_at"),
            f(r, "last_seen_at")
        ));
    }
    out.trim_end().to_string()
}

pub async fn list(client: &DaemonClient, as_json: bool) -> anyhow::Result<()> {
    let (status, v) = client
        .request("GET", "/api/client-sessions", None, None)
        .await?;
    check(status, &v, true)?;
    if as_json {
        println!("{v}");
    } else {
        println!("{}", format_list(&v));
    }
    Ok(())
}

/// `session revoke <client>` or `--id <id>`.
pub async fn revoke(
    client: &DaemonClient,
    name: Option<&str>,
    id: Option<&str>,
) -> anyhow::Result<()> {
    let (path, what) = match (name, id) {
        (Some(_), Some(_)) | (None, None) => bail!("give a client name or --id <id>, not both"),
        (None, Some(id)) => {
            if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
                bail!("invalid session id {id:?}");
            }
            (
                format!("/api/client-sessions/{id}"),
                format!("session {id}"),
            )
        }
        (Some(name), None) => {
            check_client(name)?;
            (
                format!("/api/client-sessions?client={name}"),
                format!("sessions of {name}"),
            )
        }
    };
    let (status, v) = client.request("DELETE", &path, None, None).await?;
    // 404 on an id is "unknown session"; only the collection route can mean an old daemon.
    if status == 404 && id.is_none() {
        bail!(TOO_OLD);
    }
    check(status, &v, false)?;
    let n = v.get("revoked").and_then(Value::as_u64).unwrap_or(0);
    println!("revoked {n} ({what})");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_names() {
        assert!(valid_client("ios"));
        assert!(valid_client("matt@laptop.local_1-b"));
        assert!(valid_client(&"a".repeat(64)));
        assert!(!valid_client(""));
        assert!(!valid_client(&"a".repeat(65)));
        assert!(!valid_client("my laptop"));
        assert!(!valid_client("a/b"));
        assert!(!valid_client("é"));
    }

    #[test]
    fn old_daemon_is_explained() {
        let e = check(404, &Value::Null, true).unwrap_err().to_string();
        assert!(e.contains("too old for client sessions"));
        let e = check(403, &json!({"error": {"message": "nope"}}), true)
            .unwrap_err()
            .to_string();
        assert_eq!(e, "nope (HTTP 403)");
        assert!(check(201, &Value::Null, true).is_ok());
    }

    #[test]
    fn list_formatting() {
        assert_eq!(format_list(&json!([])), "no client sessions");
        let s = format_list(&json!([{"id":"01A","client":"ios","scope":"mobile",
            "created_at":"t1","last_seen_at":"t2"}]));
        assert_eq!(s.lines().count(), 2);
        assert!(s.lines().nth(1).unwrap().contains("ios"));
    }
}
