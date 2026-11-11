//! Reload `config.toml` without restarting (`POST /api/config/reload`, SIGHUP).

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use orochi_core::Config;
use std::sync::Arc;

/// Config fields whose consumers are spawned once at startup; a change needs a restart.
pub fn restart_required(old: &Config, new: &Config) -> Vec<&'static str> {
    let mut out = Vec::new();
    let mut chk = |name: &'static str, changed: bool| {
        if changed {
            out.push(name);
        }
    };
    chk("bind", old.bind != new.bind);
    chk("data_dir", old.data_dir() != new.data_dir());
    chk("claude_bin", old.claude_bin != new.claude_bin);
    chk("tmux_bin", old.tmux_bin != new.tmux_bin);
    chk("tmux_socket", old.tmux_socket != new.tmux_socket);
    chk("web_dir", old.web_dir != new.web_dir);
    chk("forge", old.forges != new.forges);
    chk("webhook", old.webhook != new.webhook);
    chk(
        "notifications.long_run_secs",
        old.notifications.long_run_secs != new.notifications.long_run_secs,
    );
    chk(
        "rules.watch_file",
        old.rules.watch_file != new.rules.watch_file,
    );
    out
}

impl AppState {
    /// Re-read the config file, swap it in and rebuild what is derived from it. A parse or
    /// validation error leaves the running config untouched. Returns the field names that
    /// only take effect after a restart.
    pub async fn reload_config(self: &Arc<Self>) -> ApiResult<Vec<&'static str>> {
        let old = self.config();
        let path = old.source_path.clone().unwrap_or_else(Config::default_path);
        let new = Config::load(&path).map_err(|e| ApiError::BadRequest(e.to_string()))?;
        let restart = restart_required(&old, &new);
        let hub = crate::notify::hub_from_config(
            &new.notifications,
            &self.info.data_dir,
            self.bus.clone(),
        );
        self.set_config(new);
        self.set_notifier(hub);
        self.reload_rules().await;
        tracing::info!(path = %path.display(), ?restart, "config reloaded");
        self.audit(
            "config_reload",
            None,
            serde_json::json!({ "restart_required": restart }),
        )
        .await;
        Ok(restart)
    }
}

/// Reload on SIGHUP.
pub fn spawn_sighup(state: Arc<AppState>) {
    use tokio::signal::unix::{signal, SignalKind};
    let Ok(mut hup) = signal(SignalKind::hangup()) else {
        return;
    };
    tokio::spawn(async move {
        while hup.recv().await.is_some() {
            if let Err(e) = state.reload_config().await {
                tracing::warn!(error = %e, "SIGHUP config reload failed; keeping old config");
            }
        }
    });
}
