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
    chk("codex_bin", old.codex_bin != new.codex_bin);
    chk("codex_network", old.codex_network != new.codex_network);
    chk("tmux_bin", old.tmux_bin != new.tmux_bin);
    chk("tmux_socket", old.tmux_socket != new.tmux_socket);
    chk("web_dir", old.web_dir != new.web_dir);
    // Removing or disabling a forge applies at once (see `retire_removed_forges`); adding
    // or changing one needs a restart.
    let enabled = |c: &Config| -> Vec<orochi_core::config::ForgeConfig> {
        c.forges.iter().filter(|f| f.enabled).cloned().collect()
    };
    let old_forges = enabled(old);
    chk(
        "forge",
        enabled(new).iter().any(|f| !old_forges.contains(f)),
    );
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
        let login_shell = new.env.login_shell;
        self.set_config(new);
        self.user_env.set_enabled(login_shell);
        self.set_notifier(hub);
        if !self.config().allow_bypass_permissions {
            self.stop_bypass_sessions().await;
        }
        self.retire_removed_forges(&old).await;
        if old.ssh_agent != self.config().ssh_agent {
            self.start_ssh_agent().await;
        }
        if old.limits != self.config().limits {
            self.limits_config_changed().await;
        }
        if old.jobserver != self.config().jobserver {
            self.jobserver_config_changed();
        }
        if old.bazel != self.config().bazel {
            self.bazel_config_changed().await;
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use orochi_core::config::ForgeConfig;

    #[test]
    fn removing_a_forge_needs_no_restart_adding_one_does() {
        let a = ForgeConfig::default();
        let b = ForgeConfig {
            id: "ghe".into(),
            ..ForgeConfig::default()
        };
        let both = Config {
            forges: vec![a.clone(), b.clone()],
            ..Config::default()
        };
        let one = Config {
            forges: vec![a.clone()],
            ..Config::default()
        };
        assert!(restart_required(&both, &one).is_empty());
        let mut disabled = both.clone();
        disabled.forges[1].enabled = false;
        assert!(restart_required(&both, &disabled).is_empty());
        assert_eq!(restart_required(&one, &both), vec!["forge"]);
        let mut changed = one.clone();
        changed.forges[0].poll_interval_secs += 1;
        assert_eq!(restart_required(&one, &changed), vec!["forge"]);
    }
}
