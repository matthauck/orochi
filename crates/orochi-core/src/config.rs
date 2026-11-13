//! Daemon configuration (`~/.config/orochi/config.toml`, override `OROCHI_CONFIG`).
//! Data dir: `~/.local/share/orochi` (override `OROCHI_DATA_DIR`).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Bind address for HTTP/WS.
    pub bind: String,
    /// Root of the repo tree, default `~/code`. Layout: see `repos_layout`.
    pub repos_root: PathBuf,
    /// Where new clones go under `repos_root`: `host` (default, `<host>/<owner>/<repo>`) or
    /// `flat` (`<repo>`, `<repo>-<owner>` on a clash). Existing repos keep their paths.
    pub repos_layout: ReposLayout,
    /// Default worktree pool size per repo.
    pub pool_size: u32,
    /// Branch prefix, `<prefix>/<task-slug>`. Empty = no prefix.
    pub branch_prefix: String,
    /// Max concurrently running sessions.
    pub max_sessions: u32,
    /// Minutes before an idle session process is reaped.
    pub idle_reap_minutes: u32,
    /// Path to the `claude` binary.
    pub claude_bin: String,
    /// Default harness for new sessions: `claude` (headless stream-json) or `claude-tmux`
    /// (interactive claude in a tmux session). Overridden per task kind by `harnesses`, per repo
    /// by `.orochi/repo.toml` `default_harness`, and per task at creation.
    pub default_harness: String,
    /// Per task-kind harness overrides (`work`, `review`, `triage`, `scratch`).
    pub harnesses: BTreeMap<String, String>,
    /// Path to the `tmux` binary (used by the `claude-tmux` harness).
    pub tmux_bin: String,
    /// Optional tmux server socket name (`tmux -L <name>`); default: the default server.
    pub tmux_socket: Option<String>,
    /// Default permission mode passed to claude (default `auto`): `manual` (alias `default`), `acceptEdits`,
    /// `plan`, `auto`, `dontAsk` or `bypassPermissions` (needs `allow_bypass_permissions`).
    pub permission_mode: String,
    /// Per task-kind permission mode overrides (`work`, `review`, `triage`, `scratch`);
    /// kinds not listed use `permission_mode`.
    pub permission_modes: BTreeMap<String, String>,
    /// Optional default model (alias such as `sonnet` or a full model name).
    pub model: Option<String>,
    /// Optional default `--effort` (`low`, `medium`, `high`, `xhigh`, `max`); unset = claude's.
    pub effort: Option<String>,
    /// Per task-kind effort overrides (`work`, `review`, `triage`, `scratch`).
    pub efforts: BTreeMap<String, String>,
    /// Permit `bypassPermissions` (all checks off, including orochi's approval flow). Off by
    /// default: nothing, including a per-task request, can select it unless this is true.
    pub allow_bypass_permissions: bool,
    /// Days to keep snapshot refs after a task is done (0 = prune immediately).
    pub snapshot_retention_days: u32,
    /// Auto-archive tasks this many days after they were marked done (0 = off, the default).
    /// Archiving is reversible; orochi never auto-deletes.
    pub archive_done_after_days: u32,
    /// Days to keep `forge_events` rows (0 = keep forever). The audit log and transcripts are
    /// never pruned.
    pub forge_event_retention_days: u32,
    /// Directory with the built web client to serve at `/` (optional).
    pub web_dir: Option<PathBuf>,
    /// Colour theme of `orochi tui`: `auto` (default; follows `COLORFGBG`, `NO_COLOR`), `dark`,
    /// `light` or `mono`. `--theme` and `OROCHI_TUI_THEME` override it.
    pub tui_theme: Option<String>,
    /// Data dir override (normally derived from OROCHI_DATA_DIR / default).
    pub data_dir: Option<PathBuf>,
    /// Forges to poll (`[[forge]]` tables). Empty = no forge integration.
    #[serde(rename = "forge")]
    pub forges: Vec<ForgeConfig>,
    /// Push notifications (`[notifications]`).
    pub notifications: NotificationsConfig,
    /// Rule engine (`[rules]`, M4).
    pub rules: RulesConfig,
    /// Slash commands orochi sends for PR reviews (`[pr_commands]`).
    pub pr_commands: PrCommandsConfig,
    /// Optional GitHub webhook listener (`[webhook]`, off by default).
    pub webhook: WebhookConfig,
    /// Directory the config file was loaded from (not part of the file). Prompt templates
    /// referenced by rules are resolved relative to it.
    #[serde(skip)]
    pub source_dir: Option<PathBuf>,
    /// Full path of the file this config was loaded from (for reloads).
    #[serde(skip)]
    pub source_path: Option<PathBuf>,
}

/// `[webhook]` section: a separate listener that only accepts signed `POST /webhook/github`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WebhookConfig {
    pub enabled: bool,
    pub bind: String,
    /// Shared secret configured on the GitHub webhook. Falls back to `OROCHI_WEBHOOK_SECRET`.
    pub secret: Option<String>,
    /// Forge id deliveries belong to; default: the forge whose host matches the payload, else
    /// the only enabled forge.
    pub forge: Option<String>,
}

impl Default for WebhookConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: "127.0.0.1:7879".into(),
            secret: None,
            forge: None,
        }
    }
}

impl WebhookConfig {
    /// The configured secret (non-empty), else `OROCHI_WEBHOOK_SECRET`.
    pub fn resolved_secret(&self) -> Option<String> {
        self.secret
            .clone()
            .or_else(|| std::env::var("OROCHI_WEBHOOK_SECRET").ok())
            .filter(|s| !s.is_empty())
    }
}

/// `[pr_commands]` section: what orochi types into a PR session for you. Each value is static
/// text (no `{{...}}` variables): orochi appends the PR URL, as the argument of a value starting
/// with `/` (a slash command) or as a `PR:` line otherwise, and the agent reads the rest with
/// `gh`. An empty string turns that automation off.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrCommandsConfig {
    /// First message of a review task started from the UI ("Start review", `space v`).
    /// Empty = orochi's built-in review prompt.
    pub review: String,
    /// Built-in rule "respond to reviews on my PRs": sent to the PR's work task (started if
    /// there is none) when someone reviews a PR I authored.
    pub respond: String,
    /// Built-in rule "re-review after new pushes": sent to my open review task of a PR when
    /// new commits are pushed to it. Never starts a review by itself.
    pub re_review: String,
    /// Built-in rule "resume after CI finishes": sent to the PR's work task when the checks of
    /// a PR I authored finish, if that task's last `orochi-status` was `waiting`. Never starts a
    /// task by itself.
    pub ci_finished: String,
    /// Quiet period before a built-in rule acts: a burst of reviews or pushes on one PR becomes
    /// one message.
    pub debounce_secs: u64,
}

impl Default for PrCommandsConfig {
    fn default() -> Self {
        Self {
            // "" = orochi's built-in review prompt (see `Supervisor::open_pr_task`).
            review: String::new(),
            respond: "Someone reviewed this PR. Read the new review and the open review threads with `gh`, make the changes that are needed and commit locally (do not push). Then summarize what you changed, and what you left as is and why.".into(),
            re_review: "New commits were pushed to this PR and this worktree is now at the new head. Review what changed since your last review: report new findings and say which earlier findings are resolved. This is a read-only review.".into(),
            ci_finished: "CI finished on this PR. Check the results with `gh pr checks` (failed job logs: `gh run view --log-failed`), then continue where you left off.".into(),
            debounce_secs: 120,
        }
    }
}

impl PrCommandsConfig {
    /// Everything off (orochi's built-in review prompt, no built-in rules).
    pub fn off() -> Self {
        Self {
            review: String::new(),
            respond: String::new(),
            re_review: String::new(),
            ci_finished: String::new(),
            debounce_secs: 0,
        }
    }
}

/// `[rules]` section (docs/api-m4.md).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RulesConfig {
    /// Path of `rules.toml`; default `<config dir>/rules.toml`.
    pub path: Option<PathBuf>,
    /// Default per-rule rate limit (a rule can override with `max_per_hour`).
    pub max_per_hour: u32,
    /// Reload `rules.toml` automatically when its mtime changes.
    pub watch_file: bool,
}

impl Default for RulesConfig {
    fn default() -> Self {
        Self {
            path: None,
            max_per_hour: 5,
            watch_file: true,
        }
    }
}

/// One configured forge (`[[forge]]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ForgeConfig {
    /// Identifier used in URLs and as the PR mirror key, e.g. `github`.
    pub id: String,
    /// Only `github` today.
    pub kind: String,
    /// `github.com` or a GHE host.
    pub host: String,
    /// REST base URL override.
    pub api_url: Option<String>,
    /// GraphQL URL override.
    pub graphql_url: Option<String>,
    /// Explicit token; otherwise env vars / `gh auth token`.
    pub token: Option<String>,
    /// Seconds between automatic polls (default 900, 15 minutes); 0 = manual only (refresh
    /// button, `POST /api/forge/poll`, per-PR refresh, webhooks).
    pub poll_interval_secs: u64,
    pub enabled: bool,
    /// Owner/org logins (case-insensitive) that never reach this forge's API: searches add
    /// `-org:`/`-user:` qualifiers, results and notifications are dropped, per-repo calls are
    /// refused, and the daemon purges stored data for them. Empty by default.
    pub exclude_owners: Vec<String>,
    /// Optional octobot change-event stream (`[forge.octobot]`): a per-user accelerator that
    /// hints which PRs to refetch. Polling stays the baseline.
    pub octobot: Option<OctobotConfig>,
}

/// `[forge.octobot]`: subscribe to an octobot server's change-event stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OctobotConfig {
    /// `http(s)://` URL of the octobot server's event stream.
    pub endpoint: String,
    /// GitHub login to subscribe as; default: the forge's own login (the token's user).
    pub username: Option<String>,
    /// ssh-agent socket (a leading `~/` is expanded); default: `$SSH_AUTH_SOCK`.
    pub ssh_auth_sock: Option<String>,
    /// OpenSSH public key line; with an agent, only this key is tried.
    pub key: Option<String>,
    /// Sign with this unencrypted OpenSSH private key file instead of an agent.
    pub key_file: Option<String>,
    /// Seconds between full polls while the stream is connected (hints do not cover CI
    /// checks, team review requests, watched authors or repos octobot does not see).
    pub fallback_poll_secs: u64,
    pub enabled: bool,
}

impl Default for OctobotConfig {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            username: None,
            ssh_auth_sock: None,
            key: None,
            key_file: None,
            fallback_poll_secs: 1800,
            enabled: true,
        }
    }
}

impl OctobotConfig {
    /// Check the combination of keys; `forge` names the `[[forge]]` for the message.
    pub fn validate(&self, forge: &str) -> Result<(), String> {
        let e = self.endpoint.trim();
        if !(e.starts_with("http://") || e.starts_with("https://"))
            || e.contains(char::is_whitespace)
        {
            return Err(format!(
                "forge {forge}: octobot.endpoint must be an http(s) URL (got {:?})",
                self.endpoint
            ));
        }
        if self.fallback_poll_secs == 0 {
            return Err(format!(
                "forge {forge}: octobot.fallback_poll_secs must be above 0"
            ));
        }
        if self.key_file.is_some() && (self.ssh_auth_sock.is_some() || self.key.is_some()) {
            return Err(format!(
                "forge {forge}: octobot.key_file cannot be combined with ssh_auth_sock or key"
            ));
        }
        Ok(())
    }
}

impl ForgeConfig {
    /// Whether `owner` is on this forge's exclude list (case-insensitive).
    pub fn is_excluded(&self, owner: &str) -> bool {
        self.exclude_owners
            .iter()
            .any(|o| o.trim().eq_ignore_ascii_case(owner.trim()))
    }
}

impl Default for ForgeConfig {
    fn default() -> Self {
        Self {
            id: "github".into(),
            kind: "github".into(),
            host: "github.com".into(),
            api_url: None,
            graphql_url: None,
            token: None,
            poll_interval_secs: 900,
            enabled: true,
            exclude_owners: Vec::new(),
            octobot: None,
        }
    }
}

/// Notification backend selection and policy (`[notifications]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationsConfig {
    /// `ntfy`, `macos` (daemon on the Mac itself) or `none`.
    pub backend: String,
    pub ntfy_url: String,
    pub topic: String,
    pub token: Option<String>,
    /// Local-time window like `22:00-07:00` in which nothing is pushed.
    pub quiet_hours: Option<String>,
    /// Base URL of the web client, for deep links.
    pub web_base_url: Option<String>,
    /// "Turn finished" only notifies after a run at least this long.
    pub long_run_secs: u64,
    /// Bursts within this window are combined into one push.
    pub coalesce_secs: u64,
    pub kinds: NotifyKinds,
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        Self {
            backend: "none".into(),
            ntfy_url: "https://ntfy.sh".into(),
            topic: String::new(),
            token: None,
            quiet_hours: None,
            web_base_url: None,
            long_run_secs: 60,
            coalesce_secs: 10,
            kinds: NotifyKinds::default(),
        }
    }
}

/// Per-kind notification toggles (all on by default except `team_review_requested`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotifyKinds {
    pub permission: bool,
    pub turn_finished: bool,
    pub changes_requested: bool,
    pub ci_failed: bool,
    pub review_requested: bool,
    /// A review newly requested from one of my teams (default off: team requests are noisy).
    pub team_review_requested: bool,
    /// Pushes from `notify` rule actions.
    pub rule: bool,
}

impl Default for NotifyKinds {
    fn default() -> Self {
        Self {
            permission: true,
            turn_finished: true,
            changes_requested: true,
            ci_failed: true,
            review_requested: true,
            team_review_requested: false,
            rule: true,
        }
    }
}

/// `repos_layout`: how clones are arranged under `repos_root`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReposLayout {
    /// `<repos_root>/<host>/<owner>/<repo>`.
    #[default]
    Host,
    /// `<repos_root>/<repo>`; `<repo>-<owner>` (then `<repo>-<owner>-<host>`) when another
    /// repo already has that directory.
    Flat,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:7878".into(),
            repos_root: home().join("code"),
            repos_layout: ReposLayout::default(),
            pool_size: 3,
            branch_prefix: String::new(),
            max_sessions: 6,
            idle_reap_minutes: 30,
            claude_bin: "claude".into(),
            default_harness: "claude".into(),
            harnesses: BTreeMap::new(),
            tmux_bin: "tmux".into(),
            tmux_socket: None,
            // Every task kind starts in auto mode; the agent pushes and opens PRs itself.
            permission_mode: "auto".into(),
            permission_modes: BTreeMap::new(),
            model: None,
            effort: None,
            efforts: BTreeMap::new(),
            allow_bypass_permissions: false,
            snapshot_retention_days: 7,
            archive_done_after_days: 0,
            forge_event_retention_days: 30,
            web_dir: None,
            tui_theme: None,
            data_dir: None,
            forges: Vec::new(),
            notifications: NotificationsConfig::default(),
            rules: RulesConfig::default(),
            pr_commands: PrCommandsConfig::default(),
            webhook: WebhookConfig::default(),
            source_dir: None,
            source_path: None,
        }
    }
}

/// Commented starter config written by `orochi init`. Lines starting with `## ` are prose; lines
/// starting with `# ` are valid TOML that you enable by removing the `# ` (a test uncomments
/// them all and checks that the file still parses).
pub const STARTER_CONFIG: &str = r##"## orochi config. Everything is optional; delete what you do not need.
## Docs: docs/configuration.md. Overrides: OROCHI_CONFIG (this file), OROCHI_DATA_DIR (data).

## Address of the web UI / API. Keep it on loopback unless you know why not.
# bind = "127.0.0.1:7878"

## Where `orochi repo add` puts clones: <repos_root>/<host>/<owner>/<repo>.
# repos_root = "~/code"
## "flat" puts them at <repos_root>/<repo> instead (<repo>-<owner> when that name is taken).
# repos_layout = "host"

## Worktree slots per repo (= tasks that can run in parallel per repo).
# pool_size = 3

## Max concurrently running Claude sessions.
# max_sessions = 6

## Colours of `orochi tui`: auto (follows the terminal), dark, light or mono. NO_COLOR is honoured.
# tui_theme = "auto"

## Defaults passed to claude; each task can override them (`orochi task new --mode/--model/--effort`).
## permission_mode: manual | acceptEdits | plan | auto | dontAsk (`default` is an alias of manual).
## effort: low | medium | high | xhigh | max (unset = claude's default).
# model = "sonnet"
# permission_mode = "auto"
# effort = "high"
## bypassPermissions is refused unless you opt in here.
# allow_bypass_permissions = false

## Use interactive claude in tmux instead of headless (needs tmux; `orochi attach <task>`).
# default_harness = "claude-tmux"

## Per task kind (work, review, triage, scratch) overrides.
# [efforts]
# review = "medium"

## ---- PR inbox (off until you uncomment this) ----
## Uses GH_TOKEN / GITHUB_TOKEN or your `gh auth login`. Syncs every 15 minutes and when you
## press refresh; poll_interval_secs = 0 syncs only on refresh.
## To enable: remove the leading "# " from the lines below and restart the daemon.
# [[forge]]
# id = "github"
# kind = "github"
# host = "github.com"
# poll_interval_secs = 900
# exclude_owners = ["some-org"]    # orgs/users orochi must never query
## Optional: live change hints from an octobot server (restart required). Polling stays the
## safety net, at a slow fallback_poll_secs while the stream is connected. Signs with any
## ssh-agent (SSH_AUTH_SOCK, or an explicit socket such as 1Password's or gpg-agent's); the
## public key must be on your GitHub account.
# [forge.octobot]
# endpoint = "https://octobot.example.com"
# username = "mylogin"                          # default: your login on this forge
# ssh_auth_sock = "~/.gnupg/S.gpg-agent.ssh"    # default: $SSH_AUTH_SOCK
# key = "ssh-ed25519 AAAA..."                   # with an agent: only try this key
# key_file = "~/.config/orochi/octobot_ed25519"   # unencrypted key file instead of an agent
# fallback_poll_secs = 1800
# enabled = true

## ---- Push notifications via ntfy (off until you uncomment this) ----
# [notifications]
# backend = "ntfy"
# ntfy_url = "https://ntfy.sh"
# topic = "orochi-pick-a-long-random-topic"
# quiet_hours = "22:00-07:00"
## backend = "macos" shows native notifications when the daemon runs on your Mac (uses
## terminal-notifier if installed, else osascript). Whatever the backend, the web client and
## TUI also receive every notification as an event and can show desktop notifications.

## ---- PR commands (these are the defaults; "" turns one off) ----
## Static plain prompts or slash commands (e.g. "/review-pr" to run a skill of yours). No
## {{...}} variables: orochi appends the PR URL (a slash command gets it as its argument).
## review: what "Start review" sends ("" = orochi's built-in review prompt). respond: sent to
## your PR's work session when someone reviews your PR. re_review: sent to your open review
## session when the PR gets new commits. ci_finished: sent to your PR's work session when CI
## finishes, if the agent said it was waiting (orochi-status: waiting).
# [pr_commands]
# review = ""
# respond = "Someone reviewed this PR. Read the new review and the open review threads with `gh`, make the changes that are needed and commit locally (do not push). Then summarize what you changed, and what you left as is and why."
# re_review = "New commits were pushed to this PR and this worktree is now at the new head. Review what changed since your last review: report new findings and say which earlier findings are resolved. This is a read-only review."
# ci_finished = "CI finished on this PR. Check the results with `gh pr checks` (failed job logs: `gh run view --log-failed`), then continue where you left off."
# debounce_secs = 120
"##;

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

impl Config {
    /// Parse from TOML text (missing keys take defaults).
    pub fn from_toml(s: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(s)
    }

    /// Config file path: `OROCHI_CONFIG` or `~/.config/orochi/config.toml`.
    pub fn default_path() -> PathBuf {
        std::env::var_os("OROCHI_CONFIG")
            .map(PathBuf::from)
            .unwrap_or_else(|| home().join(".config/orochi/config.toml"))
    }

    /// Load from a path; a missing file yields defaults.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let mut c = match std::fs::read_to_string(path) {
            Ok(s) => Self::from_toml(&s)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => return Err(e.into()),
        };
        c.validate_settings().map_err(ConfigError::Invalid)?;
        c.source_dir = path.parent().map(Path::to_path_buf);
        c.source_path = Some(path.to_path_buf());
        Ok(c)
    }

    /// Directory holding the config file (and `rules.toml`, `prompts/`).
    pub fn config_dir(&self) -> PathBuf {
        self.source_dir
            .clone()
            .filter(|d| !d.as_os_str().is_empty())
            .or_else(|| Self::default_path().parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."))
    }

    /// Where `rules.toml` lives.
    pub fn rules_path(&self) -> PathBuf {
        self.rules
            .path
            .clone()
            .unwrap_or_else(|| self.config_dir().join("rules.toml"))
    }

    /// Data dir: config `data_dir`, else `OROCHI_DATA_DIR`, else `~/.local/share/orochi`.
    pub fn data_dir(&self) -> PathBuf {
        if let Some(p) = std::env::var_os("OROCHI_DATA_DIR") {
            return PathBuf::from(p);
        }
        self.data_dir
            .clone()
            .unwrap_or_else(|| home().join(".local/share/orochi"))
    }

    /// SQLite database path.
    pub fn db_path(&self) -> PathBuf {
        self.data_dir().join("orochi.db")
    }

    /// Bearer token file path (0600).
    pub fn token_path(&self) -> PathBuf {
        self.data_dir().join("token")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("config io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("config parse error: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("invalid config: {0}")]
    Invalid(String),
}

#[cfg(test)]
mod tests {
    #[test]
    fn repos_layout_parses() {
        use super::ReposLayout;
        assert_eq!(Config::default().repos_layout, ReposLayout::Host);
        let c = Config::from_toml("repos_layout = \"flat\"").unwrap();
        assert_eq!(c.repos_layout, ReposLayout::Flat);
        assert!(Config::from_toml("repos_layout = \"deep\"").is_err());
    }

    #[test]
    fn octobot_defaults_and_validation() {
        let c = Config::from_toml(
            "[[forge]]\nid = \"g\"\n[forge.octobot]\nendpoint = \"https://o.example.com\"",
        )
        .unwrap();
        let o = c.forges[0].octobot.clone().unwrap();
        assert!(o.enabled);
        assert_eq!(o.fallback_poll_secs, 1800);
        assert!(o.username.is_none() && o.key_file.is_none());
        assert!(c.validate_settings().is_ok());
        assert!(
            Config::from_toml("[[forge]]\nid = \"g\"").unwrap().forges[0]
                .octobot
                .is_none()
        );

        let bad = |extra: &str| {
            let t = format!(
                "[[forge]]\nid = \"g\"\n[forge.octobot]\nendpoint = \"https://o.example.com\"\n{extra}"
            );
            Config::from_toml(&t).unwrap().validate_settings()
        };
        assert!(bad("key_file = \"/k\"\nssh_auth_sock = \"/s\"").is_err());
        assert!(bad("key_file = \"/k\"\nkey = \"ssh-ed25519 AAAA\"").is_err());
        assert!(bad("key_file = \"/k\"").is_ok());
        assert!(bad("fallback_poll_secs = 0").is_err());
        let t = "[[forge]]\nid = \"g\"\n[forge.octobot]\nendpoint = \"ftp://x\"";
        assert!(Config::from_toml(t).unwrap().validate_settings().is_err());
        let t = "[[forge]]\nid = \"g\"\n[forge.octobot]";
        assert!(Config::from_toml(t).unwrap().validate_settings().is_err());
    }

    use super::*;

    #[test]
    fn defaults_and_partial_toml() {
        let c = Config::from_toml("").unwrap();
        assert_eq!(c.bind, "127.0.0.1:7878");
        let c = Config::from_toml("pool_size = 5\nbind = \"0.0.0.0:1\"").unwrap();
        assert_eq!(c.pool_size, 5);
        assert_eq!(c.max_sessions, 6);
    }

    #[test]
    fn legacy_draft_notification_kind_is_ignored() {
        let c = Config::from_toml("[notifications.kinds]\ndraft = false\nrule = false\n").unwrap();
        assert!(!c.notifications.kinds.rule);
        assert!(c.notifications.kinds.permission);
    }

    #[test]
    fn forge_and_notifications_sections() {
        let c = Config::from_toml("").unwrap();
        assert!(c.forges.is_empty());
        assert_eq!(c.notifications.backend, "none");
        let c = Config::from_toml(
            r#"
[[forge]]
id = "gh"
host = "github.com"
poll_interval_secs = 30

[[forge]]
id = "ghe"
host = "ghe.example.com"
enabled = false

[notifications]
backend = "ntfy"
topic = "t"
quiet_hours = "22:00-07:00"

[notifications.kinds]
ci_failed = false
"#,
        )
        .unwrap();
        assert_eq!(c.forges.len(), 2);
        assert_eq!(c.forges[0].poll_interval_secs, 30);
        assert!(c.forges[0].enabled);
        assert_eq!(c.forges[0].kind, "github");
        assert!(!c.forges[1].enabled);
        // Polls every 15 minutes unless configured (0 = manual only).
        assert_eq!(c.forges[1].poll_interval_secs, 900);
        // Nothing is excluded unless configured.
        assert!(c.forges[0].exclude_owners.is_empty());
        assert_eq!(c.notifications.backend, "ntfy");
        assert_eq!(c.notifications.ntfy_url, "https://ntfy.sh");
        assert!(!c.notifications.kinds.ci_failed);
        assert!(c.notifications.kinds.permission);
    }

    #[test]
    fn rules_section() {
        let c = Config::from_toml("[rules]\npath = \"/x/rules.toml\"\nmax_per_hour = 2").unwrap();
        assert_eq!(c.rules_path(), Path::new("/x/rules.toml"));
        assert_eq!(c.rules.max_per_hour, 2);
        assert!(c.rules.watch_file);
        assert_eq!(Config::default().rules.max_per_hour, 5);
    }

    #[test]
    fn pr_commands_section() {
        let d = Config::default().pr_commands;
        assert!(d.respond.starts_with("Someone reviewed this PR."));
        assert!(
            !d.respond.contains("{{")
                && !d.re_review.contains("{{")
                && !d.ci_finished.contains("{{")
        );
        assert!(d.review.is_empty());
        assert_eq!(d.debounce_secs, 120);
        let c = Config::from_toml("[pr_commands]\nrespond = \"\"\ndebounce_secs = 5").unwrap();
        assert!(c.pr_commands.respond.is_empty());
        assert!(c
            .pr_commands
            .re_review
            .starts_with("New commits were pushed"));
        assert_eq!(c.pr_commands.debounce_secs, 5);
        // Configs written before `ci_finished` existed get the default.
        assert!(c
            .pr_commands
            .ci_finished
            .starts_with("CI finished on this PR."));
        assert!(!c.pr_commands.ci_finished.starts_with('/'));
        let c = Config::from_toml("[pr_commands]\nci_finished = \"\"").unwrap();
        assert!(c.pr_commands.ci_finished.is_empty());
    }

    #[test]
    fn webhook_section_defaults_off() {
        let c = Config::from_toml("").unwrap();
        assert!(!c.webhook.enabled);
        assert_eq!(c.forge_event_retention_days, 30);
        let c = Config::from_toml(
            "forge_event_retention_days = 3\n[webhook]\nenabled = true\nbind = \"0.0.0.0:9\"\nsecret = \"s\"",
        )
        .unwrap();
        assert!(c.webhook.enabled && c.webhook.forge.is_none());
        assert_eq!(c.webhook.resolved_secret().as_deref(), Some("s"));
        assert_eq!(c.forge_event_retention_days, 3);
    }

    #[test]
    fn missing_file_gives_defaults() {
        let mut c = Config::load(Path::new("/nonexistent/orochi.toml")).unwrap();
        assert_eq!(c.config_dir(), Path::new("/nonexistent"));
        c.source_dir = None;
        c.source_path = None;
        assert_eq!(c, Config::default());
    }

    #[test]
    fn exclude_owners_is_case_insensitive() {
        let c = Config::from_toml(
            "[[forge]]\nid = \"a\"\nexclude_owners = [\"Foo\"]\n[[forge]]\nid = \"b\"\nexclude_owners = []",
        )
        .unwrap();
        assert!(c.forges[0].is_excluded("FOO") && !c.forges[0].is_excluded("bar"));
        assert!(c.forges[1].exclude_owners.is_empty());
    }
    #[test]
    fn starter_config_parses_plain_and_fully_uncommented() {
        // As written: everything is commented out, so it is the defaults.
        let c = Config::from_toml(STARTER_CONFIG).unwrap();
        assert!(c.forges.is_empty());
        // Every `# ` line enabled (forge, notifications, all keys).
        let all: String = STARTER_CONFIG
            .lines()
            .map(|l| match l.strip_prefix("# ") {
                Some(rest) => rest,
                None => l,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let c = Config::from_toml(&all).unwrap();
        assert_eq!(c.forges.len(), 1);
        assert_eq!(c.forges[0].exclude_owners, vec!["some-org".to_string()]);
        assert_eq!(c.notifications.backend, "ntfy");
        assert_eq!(c.pool_size, 3);
        // Forge block only.
        let forge_only: String = STARTER_CONFIG
            .lines()
            .map(|l| match l.strip_prefix("# ") {
                Some(rest)
                    if rest.starts_with("[[forge")
                        || rest.contains("id =")
                        || rest.starts_with("kind")
                        || rest.starts_with("host")
                        || rest.starts_with("poll")
                        || rest.starts_with("exclude") =>
                {
                    rest
                }
                _ => l,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let c = Config::from_toml(&forge_only).unwrap();
        assert_eq!(c.forges.len(), 1);
        assert_eq!(c.notifications.backend, "none");
    }
}
