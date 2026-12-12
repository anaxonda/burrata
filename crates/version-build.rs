//! Shared build script (burrata-daemon, burrata-cli): exports the app version
//! (from `src-tauri/Cargo.toml`, the release source of truth) and a build id
//! (`BURRATA_BUILD_ID`, `GITHUB_SHA`, or the git commit) as
//! `BURRATA_APP_VERSION` / `BURRATA_BUILD_ID` for version negotiation.
use std::{path::Path, process::Command};

fn git(manifest: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(manifest)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|text| !text.is_empty())
}

fn main() {
    let manifest = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let tauri = manifest.join("../../src-tauri/Cargo.toml");
    println!("cargo:rerun-if-changed={}", tauri.display());
    println!("cargo:rerun-if-env-changed=BURRATA_BUILD_ID");
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");
    let version = std::fs::read_to_string(&tauri)
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("version = \""))
                .and_then(|rest| rest.split('"').next().map(str::to_owned))
        })
        .unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").unwrap());
    println!("cargo:rustc-env=BURRATA_APP_VERSION={version}");
    let from_env = ["BURRATA_BUILD_ID", "GITHUB_SHA"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.trim().is_empty()));
    let build = from_env
        .map(|sha| sha.trim().chars().take(12).collect::<String>())
        .or_else(|| {
            if let Some(head) = git(&manifest, &["rev-parse", "--git-path", "HEAD"]) {
                println!("cargo:rerun-if-changed={}", manifest.join(head).display());
            }
            if let Some(reference) = git(&manifest, &["symbolic-ref", "-q", "HEAD"]) {
                if let Some(path) = git(&manifest, &["rev-parse", "--git-path", &reference]) {
                    println!("cargo:rerun-if-changed={}", manifest.join(path).display());
                }
            }
            git(&manifest, &["rev-parse", "--short=12", "HEAD"])
        })
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=BURRATA_BUILD_ID={build}");
}
