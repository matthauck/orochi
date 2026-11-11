// Fixture file contents for the mock diff (task "Refactor config loader" + a couple of small ones).

const L = (s: string) => s.replace(/^\n/, '').replace(/\n$/, '');

export const CONFIG_V0 = L(`
use std::fs;
use std::path::PathBuf;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct Config {
    pub bind: String,
    pub data_dir: PathBuf,
    pub pool_size: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:7878".into(),
            data_dir: PathBuf::from("~/.local/share/orochi"),
            pool_size: 3,
        }
    }
}

pub fn load(path: &PathBuf) -> Config {
    match fs::read_to_string(path) {
        Ok(s) => toml::from_str(&s).unwrap_or_default(),
        Err(_) => Config::default(),
    }
}

pub fn expand_home(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/") {
        return dirs::home_dir().unwrap().join(rest);
    }
    PathBuf::from(p)
}
`);

export const CONFIG_V1 = L(`
use std::path::PathBuf;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct Config {
    pub bind: String,
    pub data_dir: PathBuf,
    pub pool_size: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:7878".into(),
            data_dir: PathBuf::from("~/.local/share/orochi"),
            pool_size: 3,
        }
    }
}

pub fn expand_home(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/") {
        return dirs::home_dir().unwrap().join(rest);
    }
    PathBuf::from(p)
}
`);

export const CONFIG_V2 = L(`
use std::path::PathBuf;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct Config {
    pub bind: String,
    pub data_dir: PathBuf,
    pub pool_size: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:7878".into(),
            data_dir: PathBuf::from("~/.local/share/orochi"),
            pool_size: 3,
        }
    }
}

pub fn expand_home(p: &str) -> Option<PathBuf> {
    if let Some(rest) = p.strip_prefix("~/") {
        return dirs::home_dir().map(|h| h.join(rest));
    }
    Some(PathBuf::from(p))
}
`);

export const LOADER_V1 = L(`
use std::fs;
use std::path::PathBuf;

use super::Config;

/// Load the config file, falling back to defaults when it is missing.
pub fn load(path: &PathBuf) -> Config {
    match fs::read_to_string(path) {
        Ok(s) => toml::from_str(&s).unwrap_or_default(),
        Err(_) => Config::default(),
    }
}
`);

export const LOADER_V2 = L(`
use std::fs;
use std::path::PathBuf;

use super::Config;

#[derive(Debug)]
pub enum LoadError {
    Io(std::io::Error),
    Parse(toml::de::Error),
}

/// Load the config file, falling back to defaults only when it is missing.
/// A file that exists but fails to parse is an error, not a silent default.
pub fn load(path: &PathBuf) -> Result<Config, LoadError> {
    match fs::read_to_string(path) {
        Ok(s) => toml::from_str(&s).map_err(LoadError::Parse),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(LoadError::Io(e)),
    }
}
`);

export const LOADER_V3 = LOADER_V2 + L(`


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults() {
        let c = load(&PathBuf::from("/nonexistent/orochi.toml")).unwrap();
        assert_eq!(c.pool_size, 3);
    }

    #[test]
    fn bad_toml_is_an_error() {
        let dir = std::env::temp_dir().join("orochi-loader-test.toml");
        std::fs::write(&dir, "bind = [").unwrap();
        assert!(matches!(load(&dir), Err(LoadError::Parse(_))));
    }
}
`);

export const MAIN_V0 = L(`
mod config;

fn main() {
    let path = config::expand_home("~/.config/orochi/config.toml");
    let cfg = config::load(&path);
    println!("binding {}", cfg.bind);
    run(cfg);
}

fn run(cfg: config::Config) {
    // start the daemon
    let _ = cfg;
}
`);

export const MAIN_V2 = L(`
mod config;

use config::loader;

fn main() {
    let Some(path) = config::expand_home("~/.config/orochi/config.toml") else {
        eprintln!("cannot resolve home directory");
        std::process::exit(2);
    };
    let cfg = match loader::load(&path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("config error: {e:?}");
            std::process::exit(2);
        }
    };
    println!("binding {}", cfg.bind);
    run(cfg);
}

fn run(cfg: config::Config) {
    // start the daemon
    let _ = cfg;
}
`);

export const CARGO_V0 = L(`
[package]
name = "orochi-cli"
version = "0.1.0"
edition = "2021"

[dependencies]
serde = { version = "1", features = ["derive"] }
toml = "0.8"
dirs = "5"
`);
export const CARGO_V2 = CARGO_V0 + '\nthiserror = "2"';

export const README_V3 = L(`
# orochi-cli

Config is read from \`~/.config/orochi/config.toml\`.

A config file that exists but does not parse is now a hard error instead of
silently falling back to defaults.
`);

export const SCHED_BASE = L(`
#[tokio::test]
async fn scheduler_leases_in_order() {
    let pool = Pool::new(2).await;
    let a = pool.lease().await;
    let b = pool.lease().await;
    assert_ne!(a.id, b.id);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(pool.free_count(), 0);
}
`);
export const SCHED_LIVE = L(`
#[tokio::test]
async fn scheduler_leases_in_order() {
    let pool = Pool::new(2).await;
    let a = pool.lease().await;
    let b = pool.lease().await;
    assert_ne!(a.id, b.id);
    pool.wait_idle().await;
    assert_eq!(pool.free_count(), 0);
}
`);
