//! `orochi install`: fetch the shared Bazel pool's executor (NativeLink) on the user's request
//! (`docs/build-resources.md`, "Installing the executor"). orochi never bundles or links it:
//! the prebuilt release binary is downloaded, checked against a pinned SHA-256 and put in
//! `<data_dir>/bin`, or the same version is built from source with `cargo install`.

use anyhow::{anyhow, bail, Context};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The NativeLink release orochi is tested with; it generates that version's config.
pub const NATIVELINK_VERSION: &str = "1.10.0";
/// Minimum Rust toolchain for building [`NATIVELINK_VERSION`] from source (its `rust-version`).
pub const NATIVELINK_RUST_VERSION: &str = "1.97.1";
pub const NATIVELINK_REPO: &str = "https://github.com/TraceMachina/nativelink";
/// Shown before every install.
pub const LICENSE_NOTE: &str = "NativeLink is licensed under the Functional Source License \
     (FSL-1.1, which becomes Apache 2.0 after two years); orochi does not ship it. \
     Source and license: https://github.com/TraceMachina/nativelink";

/// SHA-256 of [`NATIVELINK_VERSION`]'s release tarballs, by target (from its `.sha256` list).
const PINNED_SHA256: &[(&str, &str)] = &[
    (
        "aarch64-apple-darwin",
        "3a4b910ed9b00d2a9ee856f0edf1d75f78e9a9e4856d5157952a4f97f9af3c4e",
    ),
    (
        "aarch64-unknown-linux-musl",
        "a30318aee568161a803ebe67891eeb4c6be068d68271d02f2b3c0ec8f40cd786",
    ),
    (
        "x86_64-unknown-linux-musl",
        "9c1862a0cd23359bf1472ba4844cba5f773db704132a48cb464e8ee19d1ec9b1",
    ),
];

/// The executor binary's file name.
pub const EXECUTOR_BIN: &str = "nativelink";

/// Where `orochi install` puts executables: `<data_dir>/bin`.
pub fn bin_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("bin")
}

/// The release target for this machine, when NativeLink publishes a prebuilt binary for it.
pub fn target() -> Option<&'static str> {
    target_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn target_for(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-musl"),
        ("linux", "x86_64") => Some("x86_64-unknown-linux-musl"),
        _ => None,
    }
}

fn tarball_name(version: &str, target: &str) -> String {
    format!("nativelink-{version}-{target}.tar.gz")
}

/// Base of the release downloads: `<repo>/releases/download`.
pub fn default_release_base() -> String {
    format!("{NATIVELINK_REPO}/releases/download")
}

/// The checksum for `file` in a `sha256sum`-style list (`<hex>  <file>` lines).
fn sha_from_list(list: &str, file: &str) -> Option<String> {
    list.lines().find_map(|l| {
        let mut parts = l.split_whitespace();
        let sum = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        (name == file && sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| sum.to_ascii_lowercase())
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

async fn fetch(client: &reqwest::Client, url: &str) -> anyhow::Result<Vec<u8>> {
    let resp = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("downloading {url}"))?;
    if !resp.status().is_success() {
        bail!("downloading {url}: HTTP {}", resp.status());
    }
    Ok(resp.bytes().await?.to_vec())
}

/// Download `version`'s prebuilt executor for this machine from `release_base`, verify it and
/// install it as `<data_dir>/bin/nativelink`. [`NATIVELINK_VERSION`] is checked against the
/// checksums pinned here; another version against that release's own `.sha256` list.
pub async fn install_prebuilt(
    data_dir: &Path,
    version: &str,
    release_base: &str,
) -> anyhow::Result<PathBuf> {
    let target = target().ok_or_else(|| {
        anyhow!(
            "NativeLink publishes no prebuilt binary for {} {}; use `orochi install --from-source`",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600))
        .build()?;
    let file = tarball_name(version, target);
    let base = release_base.trim_end_matches('/');
    let expected = match PINNED_SHA256.iter().find(|(t, _)| *t == target) {
        Some((_, sum)) if version == NATIVELINK_VERSION => (*sum).to_string(),
        _ => {
            let url = format!("{base}/v{version}/nativelink-{version}.sha256");
            let list = String::from_utf8_lossy(&fetch(&client, &url).await?).into_owned();
            sha_from_list(&list, &file)
                .ok_or_else(|| anyhow!("{url} lists no checksum for {file}"))?
        }
    };
    let bytes = fetch(&client, &format!("{base}/v{version}/{file}")).await?;
    install_tarball(data_dir, &bytes, &expected)
}

/// Verify `tarball` against `expected` (hex SHA-256) and install the `nativelink` binary it holds.
pub fn install_tarball(data_dir: &Path, tarball: &[u8], expected: &str) -> anyhow::Result<PathBuf> {
    let got = sha256_hex(tarball);
    if !got.eq_ignore_ascii_case(expected) {
        bail!("checksum mismatch: expected {expected}, got {got}; nothing was installed");
    }
    let bin = bin_dir(data_dir);
    std::fs::create_dir_all(&bin)?;
    let tmp = tempfile::tempdir_in(&bin)?;
    let archive = tmp.path().join("nativelink.tar.gz");
    std::fs::write(&archive, tarball)?;
    // The system `tar` (both macOS and Linux have one) rather than an archive crate; only the
    // binary is extracted, so nothing else in the archive can land anywhere.
    let out = std::process::Command::new("tar")
        .arg("-xzf")
        .arg(&archive)
        .arg("-C")
        .arg(tmp.path())
        .arg(EXECUTOR_BIN)
        .output()
        .context("running tar")?;
    if !out.status.success() {
        bail!(
            "extracting {}: {}",
            archive.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let extracted = tmp.path().join(EXECUTOR_BIN);
    let meta = std::fs::symlink_metadata(&extracted)?;
    if !meta.file_type().is_file() {
        bail!("the archive's {EXECUTOR_BIN} is not a regular file");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&extracted, std::fs::Permissions::from_mode(0o755))?;
    }
    let dest = bin.join(EXECUTOR_BIN);
    std::fs::rename(&extracted, &dest)?;
    Ok(dest)
}

/// The executor binary to run: `executor` as a path when it contains a `/`; otherwise the
/// name in `<data_dir>/bin` (where `orochi install` puts it), then on `path_var`.
pub fn resolve_executor(
    executor: &str,
    data_dir: &Path,
    path_var: Option<&str>,
) -> Option<PathBuf> {
    let executor = executor.trim();
    if executor.is_empty() {
        return None;
    }
    if executor.contains('/') {
        let p = match executor.strip_prefix("~/") {
            Some(rest) => dirs::home_dir()?.join(rest),
            None => PathBuf::from(executor),
        };
        return p.is_file().then_some(p);
    }
    let installed = bin_dir(data_dir).join(executor);
    if installed.is_file() {
        return Some(installed);
    }
    path_var?
        .split(':')
        .filter(|d| !d.is_empty())
        .map(|d| Path::new(d).join(executor))
        .find(|p| p.is_file())
}

/// `cargo` arguments that build `version` from source into `<data_dir>/bin` (`toolchain`, when
/// set, is passed as `+<toolchain>` for rustup).
pub fn source_install_args(version: &str, data_dir: &Path, toolchain: Option<&str>) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(t) = toolchain {
        args.push(format!("+{t}"));
    }
    args.extend(
        [
            "install",
            "--locked",
            "--git",
            NATIVELINK_REPO,
            "--tag",
            &format!("v{version}"),
            EXECUTOR_BIN,
            "--root",
        ]
        .map(String::from),
    );
    args.push(data_dir.display().to_string());
    args
}

/// `rustc 1.94.1 (e408947bf 2026-03-25)` -> `(1, 94, 1)`.
pub fn parse_rustc_version(out: &str) -> Option<(u32, u32, u32)> {
    parse_version(out.split_whitespace().nth(1)?)
}

/// `1.97.1` -> `(1, 97, 1)` (a missing patch is 0; pre-release suffixes are ignored).
pub fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let core = v.split(['-', '+']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u32>().ok());
    Some((it.next()??, it.next()??, it.next().flatten().unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets() {
        assert_eq!(target_for("macos", "aarch64"), Some("aarch64-apple-darwin"));
        assert_eq!(
            target_for("linux", "x86_64"),
            Some("x86_64-unknown-linux-musl")
        );
        assert_eq!(
            target_for("linux", "aarch64"),
            Some("aarch64-unknown-linux-musl")
        );
        assert_eq!(target_for("macos", "x86_64"), None);
        // Every target has a pinned checksum.
        for t in [
            "aarch64-apple-darwin",
            "aarch64-unknown-linux-musl",
            "x86_64-unknown-linux-musl",
        ] {
            assert!(PINNED_SHA256.iter().any(|(p, _)| *p == t), "{t}");
        }
    }

    #[test]
    fn checksum_list() {
        let list = "3a4b910ed9b00d2a9ee856f0edf1d75f78e9a9e4856d5157952a4f97f9af3c4e  nativelink-1.10.0-aarch64-apple-darwin.tar.gz\n\
                    a30318aee568161a803ebe67891eeb4c6be068d68271d02f2b3c0ec8f40cd786 *nativelink-1.10.0-aarch64-unknown-linux-musl.tar.gz\n";
        assert_eq!(
            sha_from_list(list, "nativelink-1.10.0-aarch64-unknown-linux-musl.tar.gz").as_deref(),
            Some("a30318aee568161a803ebe67891eeb4c6be068d68271d02f2b3c0ec8f40cd786")
        );
        assert!(
            sha_from_list(list, "nativelink-1.10.0-x86_64-unknown-linux-musl.tar.gz").is_none()
        );
        assert!(sha_from_list("short  f.tar.gz", "f.tar.gz").is_none());
    }

    /// A tarball holding `nativelink` (a script) plus a file that must not be extracted.
    fn fake_tarball(dir: &Path) -> Vec<u8> {
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join(EXECUTOR_BIN), "#!/bin/sh\necho fake\n").unwrap();
        std::fs::write(src.join("README.md"), "readme").unwrap();
        let out = dir.join("t.tar.gz");
        let st = std::process::Command::new("tar")
            .arg("-czf")
            .arg(&out)
            .arg("-C")
            .arg(&src)
            .args([EXECUTOR_BIN, "README.md"])
            .status()
            .unwrap();
        assert!(st.success());
        std::fs::read(out).unwrap()
    }

    #[test]
    fn installs_a_verified_tarball_and_refuses_a_bad_one() {
        let dir = tempfile::tempdir().unwrap();
        let tarball = fake_tarball(dir.path());
        let data = dir.path().join("data");
        let err = install_tarball(&data, &tarball, &"0".repeat(64)).unwrap_err();
        assert!(err.to_string().contains("checksum mismatch"), "{err}");
        assert!(!bin_dir(&data).join(EXECUTOR_BIN).exists());

        let dest = install_tarball(&data, &tarball, &sha256_hex(&tarball)).unwrap();
        assert_eq!(dest, bin_dir(&data).join(EXECUTOR_BIN));
        assert_eq!(
            std::fs::read_to_string(&dest).unwrap(),
            "#!/bin/sh\necho fake\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dest).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        // Only the binary: no README next to it, no temp dir left behind.
        let names: Vec<_> = std::fs::read_dir(bin_dir(&data))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from(EXECUTOR_BIN)]);
    }

    #[test]
    fn source_args_and_versions() {
        let args = source_install_args("1.10.0", Path::new("/d"), Some("1.97.1"));
        assert_eq!(
            args,
            [
                "+1.97.1",
                "install",
                "--locked",
                "--git",
                NATIVELINK_REPO,
                "--tag",
                "v1.10.0",
                "nativelink",
                "--root",
                "/d"
            ]
        );
        assert_eq!(
            parse_rustc_version("rustc 1.94.1 (e408947bf 2026-03-25)"),
            Some((1, 94, 1))
        );
        assert_eq!(parse_version("1.97.1"), Some((1, 97, 1)));
        assert_eq!(parse_version("1.99"), Some((1, 99, 0)));
        assert_eq!(parse_version("1.100.0-nightly"), Some((1, 100, 0)));
        assert!(parse_version("x").is_none());
    }
}
