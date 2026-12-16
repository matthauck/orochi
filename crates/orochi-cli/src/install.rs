//! `orochi install`: fetch the external tools orochi manages, today the shared Bazel pool's
//! executor (NativeLink; `docs/build-resources.md`). Runs on the daemon's host.

use anyhow::{bail, Context};
use orochi_daemon::bazel_install::{
    self, parse_rustc_version, parse_version, LICENSE_NOTE, NATIVELINK_RUST_VERSION,
    NATIVELINK_VERSION,
};
use std::path::Path;
use std::process::Command;

pub struct Opts {
    pub from_source: bool,
    pub version: Option<String>,
    pub yes: bool,
}

pub async fn run(data_dir: &Path, opts: Opts) -> anyhow::Result<()> {
    let version = opts
        .version
        .clone()
        .unwrap_or_else(|| NATIVELINK_VERSION.to_string());
    if parse_version(&version).is_none() {
        bail!("--version: expected a release like {NATIVELINK_VERSION}, got {version:?}");
    }
    println!("{LICENSE_NOTE}\n");
    let dest = bazel_install::bin_dir(data_dir);
    if opts.from_source {
        from_source(data_dir, &version, opts.yes)?;
    } else {
        println!(
            "downloading NativeLink {version} (prebuilt, checksum verified) into {}",
            dest.display()
        );
        bazel_install::install_prebuilt(data_dir, &version, &bazel_install::default_release_base())
            .await?;
    }
    println!(
        "installed {}",
        dest.join(bazel_install::EXECUTOR_BIN).display()
    );
    if version != NATIVELINK_VERSION {
        println!(
            "note: orochi is tested with NativeLink {NATIVELINK_VERSION}; the executor config it writes may not suit {version}"
        );
    }
    println!(
        "enable the pool per repo with `[bazel] pool = true` in <repo>/.orochi/repo.toml (docs/build-resources.md)"
    );
    Ok(())
}

/// `cargo install` the pinned version into `<data_dir>/bin`, with a new enough toolchain.
fn from_source(data_dir: &Path, version: &str, yes: bool) -> anyhow::Result<()> {
    let need = parse_version(NATIVELINK_RUST_VERSION).unwrap_or((1, 0, 0));
    let have = Command::new("rustc")
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| parse_rustc_version(&String::from_utf8_lossy(&o.stdout)));
    let toolchain = match have {
        None => {
            bail!("--from-source needs Rust (cargo and rustc); install it from https://rustup.rs")
        }
        // Only the pinned version's requirement is known; other versions try the default.
        Some(v) if v >= need || version != NATIVELINK_VERSION => None,
        Some(v) => {
            let has_rustup = Command::new("rustup").arg("--version").output().is_ok();
            if !has_rustup {
                bail!(
                    "NativeLink {version} needs Rust {NATIVELINK_RUST_VERSION}, but rustc is {}.{}.{}; update Rust and retry",
                    v.0, v.1, v.2
                );
            }
            let installed = Command::new("rustup")
                .args(["toolchain", "list"])
                .output()
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .any(|l| l.starts_with(NATIVELINK_RUST_VERSION))
                })
                .unwrap_or(false);
            if !installed {
                if !yes && !confirm(&format!(
                    "rustc is {}.{}.{}; NativeLink needs {NATIVELINK_RUST_VERSION}. Install that toolchain with rustup? [y/N] ",
                    v.0, v.1, v.2
                ))? {
                    bail!("aborted; nothing installed");
                }
                let st = Command::new("rustup")
                    .args([
                        "toolchain",
                        "install",
                        NATIVELINK_RUST_VERSION,
                        "--profile",
                        "minimal",
                    ])
                    .status()
                    .context("running rustup")?;
                if !st.success() {
                    bail!("rustup toolchain install {NATIVELINK_RUST_VERSION} failed");
                }
            }
            Some(NATIVELINK_RUST_VERSION)
        }
    };
    let args = bazel_install::source_install_args(version, data_dir, toolchain);
    println!(
        "building NativeLink {version} from source (several minutes): cargo {}",
        args.join(" ")
    );
    let st = Command::new("cargo")
        .args(&args)
        .status()
        .context("running cargo")?;
    if !st.success() {
        bail!("cargo install failed");
    }
    Ok(())
}

fn confirm(prompt: &str) -> anyhow::Result<bool> {
    use std::io::{IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        bail!("stdin is not a terminal; pass --yes to confirm");
    }
    print!("{prompt}");
    std::io::stdout().flush().ok();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(matches!(line.trim().to_lowercase().as_str(), "y" | "yes"))
}
