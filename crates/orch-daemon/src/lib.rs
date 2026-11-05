//! orch-daemon: supervisor, HTTP/WS API (see docs/api.md), orch MCP approve server.
//! Stub: the daemon agent fills this in.

use orch_core::Config;

/// Run the daemon until shutdown. TODO.
pub async fn run(_config: Config) -> anyhow::Result<()> {
    anyhow::bail!("daemon not implemented")
}

/// Stdio MCP server exposing the `approve` tool; forwards to the daemon via
/// `POST /internal/permissions`. TODO.
pub async fn mcp_approve(_session: String, _daemon_url: String) -> anyhow::Result<()> {
    anyhow::bail!("mcp-approve not implemented")
}
