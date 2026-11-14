//! Client profiles (`<config dir>/profiles.toml`): daemons a client can connect to, either the
//! local one, one on another machine through an SSH tunnel, or one at a plain URL. Pure parsing
//! and validation; the tunnel itself lives in the CLI. See docs/remote.md.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Name of the implicit profile for the daemon described by `config.toml` on this machine.
pub const LOCAL: &str = "local";

/// Default daemon port on the remote's loopback.
pub const DEFAULT_REMOTE_PORT: u16 = 7878;

/// How a profile reaches its daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The daemon of this machine's `config.toml`.
    Local,
    /// Through `ssh -L 127.0.0.1:<local_port>:127.0.0.1:<remote_port> <dest>`.
    Ssh {
        dest: String,
        remote_port: u16,
        local_port: u16,
        remote_orochi: Option<String>,
        ssh_args: Vec<String>,
    },
    /// A daemon reachable at `url`, its token in `token_file` (else `OROCHI_TOKEN`).
    Url {
        url: String,
        token_file: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub target: Target,
}

impl Profile {
    pub fn local() -> Self {
        Self {
            name: LOCAL.into(),
            target: Target::Local,
        }
    }

    /// `local` | `ssh` | `url` (the `kind` of `orochi profile list --json`).
    pub fn kind(&self) -> &'static str {
        match self.target {
            Target::Local => "local",
            Target::Ssh { .. } => "ssh",
            Target::Url { .. } => "url",
        }
    }
}

/// Parsed `profiles.toml`, with `local` first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profiles {
    pub default: String,
    pub list: Vec<Profile>,
}

impl Default for Profiles {
    fn default() -> Self {
        Self {
            default: LOCAL.into(),
            list: vec![Profile::local()],
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields)]
struct RawFile {
    default: Option<String>,
    #[serde(default)]
    profile: Vec<RawProfile>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawProfile {
    name: String,
    ssh: Option<String>,
    url: Option<String>,
    remote_port: Option<u16>,
    local_port: Option<u16>,
    remote_orochi: Option<String>,
    #[serde(default)]
    ssh_args: Vec<String>,
    token_file: Option<String>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProfileError {
    #[error("profiles.toml: {0}")]
    Parse(String),
    #[error("profiles.toml: {0}")]
    Invalid(String),
}

/// 32-bit FNV-1a, for the stable default local port.
fn fnv1a32(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// Default local port of an SSH profile: `17800 + fnv1a32(name) % 200`. Stable, so the profile
/// keeps its web origin (and the web client's stored settings) across runs.
pub fn default_local_port(name: &str) -> u16 {
    17800 + (fnv1a32(name) % 200) as u16
}

fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 40
        && n.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn expand_home(s: &str, home: &std::path::Path) -> PathBuf {
    match s.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(s),
    }
}

impl Profiles {
    /// Parse `profiles.toml` text. `home` expands `~/` in `token_file`.
    pub fn parse(text: &str, home: &std::path::Path) -> Result<Self, ProfileError> {
        let raw: RawFile = toml::from_str(text).map_err(|e| ProfileError::Parse(e.to_string()))?;
        let bad = |m: String| Err(ProfileError::Invalid(m));
        let mut list = vec![Profile::local()];
        let mut ports: Vec<(u16, String)> = Vec::new();
        for p in raw.profile {
            if !valid_name(&p.name) {
                return bad(format!(
                    "profile name {:?} must be 1-40 of [a-z0-9_-]",
                    p.name
                ));
            }
            if p.name == LOCAL {
                return bad("`local` is reserved for this machine's daemon".into());
            }
            if list.iter().any(|q| q.name == p.name) {
                return bad(format!("profile {:?} is defined twice", p.name));
            }
            let target = match (p.ssh, p.url) {
                (Some(dest), None) => {
                    let dest = dest.trim().to_string();
                    if dest.is_empty() || dest.starts_with('-') {
                        return bad(format!("profile {:?}: bad ssh destination", p.name));
                    }
                    if p.token_file.is_some() {
                        return bad(format!(
                            "profile {:?}: token_file is for url profiles (ssh reads the token over ssh)",
                            p.name
                        ));
                    }
                    let local_port = p.local_port.unwrap_or_else(|| default_local_port(&p.name));
                    if let Some((_, other)) = ports.iter().find(|(port, _)| *port == local_port) {
                        return bad(format!(
                            "profiles {other:?} and {:?} both use local port {local_port}; set local_port on one",
                            p.name
                        ));
                    }
                    ports.push((local_port, p.name.clone()));
                    Target::Ssh {
                        dest,
                        remote_port: p.remote_port.unwrap_or(DEFAULT_REMOTE_PORT),
                        local_port,
                        remote_orochi: p.remote_orochi.filter(|s| !s.trim().is_empty()),
                        ssh_args: p.ssh_args,
                    }
                }
                (None, Some(url)) => {
                    let url = url.trim().trim_end_matches('/').to_string();
                    if !(url.starts_with("http://") || url.starts_with("https://")) {
                        return bad(format!("profile {:?}: url must be http(s)", p.name));
                    }
                    if p.remote_port.is_some()
                        || p.local_port.is_some()
                        || p.remote_orochi.is_some()
                        || !p.ssh_args.is_empty()
                    {
                        return bad(format!(
                            "profile {:?}: remote_port, local_port, remote_orochi and ssh_args are for ssh profiles",
                            p.name
                        ));
                    }
                    Target::Url {
                        url,
                        token_file: p.token_file.map(|t| expand_home(&t, home)),
                    }
                }
                _ => {
                    return bad(format!(
                        "profile {:?} needs exactly one of `ssh` or `url`",
                        p.name
                    ))
                }
            };
            list.push(Profile {
                name: p.name,
                target,
            });
        }
        let default = raw.default.unwrap_or_else(|| LOCAL.into());
        if !list.iter().any(|p| p.name == default) {
            return bad(format!("default profile {default:?} is not defined"));
        }
        Ok(Self { default, list })
    }

    pub fn get(&self, name: &str) -> Option<&Profile> {
        self.list.iter().find(|p| p.name == name)
    }

    pub fn names(&self) -> Vec<String> {
        self.list.iter().map(|p| p.name.clone()).collect()
    }
}

/// What `orochi profile path` writes when `profiles.toml` is missing.
pub const TEMPLATE: &str = r#"# orochi client profiles: daemons this machine can connect to (docs/remote.md).
# `local` (this machine's daemon, from config.toml) always exists.

# Profile used when none is given (`--profile`, OROCHI_PROFILE). Default: "local".
# default = "devbox"

# [[profile]]
# name = "devbox"
# ssh = "devbox"                  # ssh destination: a Host from ~/.ssh/config, or user@host
# remote_port = 7878              # the daemon's port on the remote's loopback
# local_port = 17842              # port on this machine; default: derived from the name
# remote_orochi = "orochi"        # remote command that mints a session (`<it> session new ...`)
# ssh_args = ["-J", "bastion"]    # extra ssh arguments
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn empty_and_template_are_just_local() {
        let h = Path::new("/h");
        assert_eq!(Profiles::parse("", h).unwrap(), Profiles::default());
        assert_eq!(Profiles::parse(TEMPLATE, h).unwrap(), Profiles::default());
    }

    #[test]
    fn parses_ssh_and_url_profiles() {
        let p = Profiles::parse(
            r#"
default = "devbox"
[[profile]]
name = "devbox"
ssh = "me@dev.example"
ssh_args = ["-J", "bastion"]
[[profile]]
name = "two"
ssh = "two"
remote_port = 7979
local_port = 18000
remote_orochi = "/opt/orochi/bin/orochi"
[[profile]]
name = "direct"
url = "http://127.0.0.1:7979/"
token_file = "~/t"
"#,
            Path::new("/h"),
        )
        .unwrap();
        assert_eq!(p.default, "devbox");
        assert_eq!(p.names(), ["local", "devbox", "two", "direct"]);
        assert_eq!(
            p.get("devbox").unwrap().target,
            Target::Ssh {
                dest: "me@dev.example".into(),
                remote_port: 7878,
                local_port: default_local_port("devbox"),
                remote_orochi: None,
                ssh_args: vec!["-J".into(), "bastion".into()],
            }
        );
        assert!(matches!(
            p.get("two").unwrap().target,
            Target::Ssh {
                remote_port: 7979,
                local_port: 18000,
                ..
            }
        ));
        assert_eq!(
            p.get("direct").unwrap().target,
            Target::Url {
                url: "http://127.0.0.1:7979".into(),
                token_file: Some(PathBuf::from("/h/t")),
            }
        );
        assert_eq!(p.get("direct").unwrap().kind(), "url");
    }

    #[test]
    fn default_local_port_is_stable_and_in_range() {
        let a = default_local_port("devbox");
        assert_eq!(a, default_local_port("devbox"));
        assert!((17800..18000).contains(&a));
        assert_ne!(default_local_port("a"), default_local_port("b"));
    }

    #[test]
    fn rejects_bad_profiles() {
        let h = Path::new("/h");
        let err = |t: &str| Profiles::parse(t, h).unwrap_err().to_string();
        assert!(err("[[profile]]\nname = \"local\"\nssh = \"x\"").contains("reserved"));
        assert!(err("[[profile]]\nname = \"Dev Box\"\nssh = \"x\"").contains("[a-z0-9_-]"));
        assert!(
            err("[[profile]]\nname = \"a\"\nssh = \"x\"\nurl = \"http://x\"")
                .contains("exactly one")
        );
        assert!(err("[[profile]]\nname = \"a\"").contains("exactly one"));
        assert!(err("[[profile]]\nname = \"a\"\nssh = \"-oProxyCommand=x\"")
            .contains("ssh destination"));
        assert!(err("[[profile]]\nname = \"a\"\nurl = \"ftp://x\"").contains("http(s)"));
        assert!(
            err("[[profile]]\nname = \"a\"\nurl = \"http://x\"\nlocal_port = 1")
                .contains("for ssh profiles")
        );
        assert!(
            err("[[profile]]\nname = \"a\"\nssh = \"x\"\ntoken_file = \"t\"")
                .contains("token_file")
        );
        assert!(err("default = \"nope\"").contains("not defined"));
        assert!(err(
            "[[profile]]\nname = \"a\"\nssh = \"x\"\n[[profile]]\nname = \"a\"\nssh = \"y\""
        )
        .contains("twice"));
        assert!(err("[[profile]]\nname = \"a\"\nssh = \"x\"\nlocal_port = 18000\n[[profile]]\nname = \"b\"\nssh = \"y\"\nlocal_port = 18000").contains("both use local port"));
        assert!(err("bogus = 1").contains("unknown field"));
    }
}
