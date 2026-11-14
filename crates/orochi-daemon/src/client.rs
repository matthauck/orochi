//! Small client helpers for the CLI: HTTP via reqwest, and raw HTTP/1.1 over the Unix socket.

use serde_json::Value;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// `(status, body)` of a response.
pub type RawResponse = (u16, Vec<u8>);

/// One HTTP/1.1 request over a Unix socket (`Connection: close`).
pub async fn unix_request(
    socket: &Path,
    method: &str,
    path: &str,
    token: &str,
    body: Option<&Value>,
) -> std::io::Result<RawResponse> {
    let mut s = tokio::net::UnixStream::connect(socket).await?;
    let payload = body.map(|b| b.to_string()).unwrap_or_default();
    // No token: the daemon identifies a same-user peer on the socket itself.
    let auth = if token.is_empty() {
        String::new()
    } else {
        format!("Authorization: Bearer {token}\r\n")
    };
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: orochi\r\n{auth}\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    s.write_all(req.as_bytes()).await?;
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await?;
    parse_response(&buf).ok_or_else(|| std::io::Error::other("malformed HTTP response"))
}

fn parse_response(buf: &[u8]) -> Option<RawResponse> {
    let split = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&buf[..split]).ok()?;
    let body = &buf[split + 4..];
    let mut lines = head.lines();
    let status: u16 = lines.next()?.split_whitespace().nth(1)?.parse().ok()?;
    let chunked = lines.any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("transfer-encoding:") && l.contains("chunked")
    });
    Some((
        status,
        if chunked {
            dechunk(body)?
        } else {
            body.to_vec()
        },
    ))
}

fn dechunk(mut b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = b.windows(2).position(|w| w == b"\r\n")?;
        let size = usize::from_str_radix(
            std::str::from_utf8(&b[..eol])
                .ok()?
                .split(';')
                .next()?
                .trim(),
            16,
        )
        .ok()?;
        b = &b[eol + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(b.get(..size)?);
        b = b.get(size + 2..)?;
    }
}

/// Client for the daemon API (preferred: the Unix socket, which needs no token).
pub struct DaemonClient {
    pub base: String,
    /// Bearer token for HTTP/TCP (and the socket when set); empty: none, socket only.
    pub token: String,
    pub socket: Option<std::path::PathBuf>,
    http: reqwest::Client,
}

impl DaemonClient {
    pub fn new(
        base: impl Into<String>,
        token: impl Into<String>,
        socket: Option<std::path::PathBuf>,
    ) -> Self {
        Self {
            base: base.into().trim_end_matches('/').to_string(),
            token: token.into(),
            socket,
            http: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(3))
                .build()
                .unwrap_or_default(),
        }
    }

    /// Request returning `(status, json)`. Uses the socket first if configured and present.
    pub async fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        timeout: Option<Duration>,
    ) -> anyhow::Result<(u16, Value)> {
        if let Some(sock) = self.socket.as_ref().filter(|s| s.exists()) {
            let fut = unix_request(sock, method, path, &self.token, body.as_ref());
            let r = match timeout {
                Some(t) => tokio::time::timeout(t, fut)
                    .await
                    .map_err(|_| anyhow::anyhow!("timed out"))?,
                None => fut.await,
            };
            if let Ok((status, bytes)) = r {
                return Ok((
                    status,
                    serde_json::from_slice(&bytes).unwrap_or(Value::Null),
                ));
            }
        }
        let m = reqwest::Method::from_bytes(method.as_bytes())?;
        let mut rb = self.http.request(m, format!("{}{}", self.base, path));
        if !self.token.is_empty() {
            rb = rb.bearer_auth(&self.token);
        }
        if let Some(t) = timeout {
            rb = rb.timeout(t);
        }
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let resp = rb.send().await?;
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await?;
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// Mint a client session (`POST /api/client-sessions`) and return the daemon's answer
    /// (`id`, `client`, `scope`, `created_at`, `token`). Over the socket this needs no token;
    /// that is how a local client gets one for HTTP/TCP use.
    pub async fn mint_session(&self, client: &str, scope: &str) -> anyhow::Result<Value> {
        self.call(
            "POST",
            "/api/client-sessions",
            Some(serde_json::json!({"client": client, "scope": scope})),
        )
        .await
    }

    /// Like [`request`] but turns non-2xx into an error carrying the API message.
    pub async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> anyhow::Result<Value> {
        let (status, v) = self.request(method, path, body, None).await?;
        if !(200..300).contains(&status) {
            let msg = v
                .pointer("/error/message")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("HTTP {status}"));
            anyhow::bail!("{msg} (HTTP {status})");
        }
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_chunked() {
        let r = parse_response(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}").unwrap();
        assert_eq!(r, (200, b"{}".to_vec()));
        let r = parse_response(b"HTTP/1.1 409 Conflict\r\ntransfer-encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n").unwrap();
        assert_eq!(r, (409, b"abcde".to_vec()));
    }
}
