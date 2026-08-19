//! Downloads and caches an isolated, pinned Node.js runtime for the app to use,
//! so the rest of the pipeline never depends on (or fights with) whatever
//! Node install — if any — happens to exist on the user's system.
//!
//! ## Executable path convention
//!
//! [`ensure_node`] returns the path to a directory `D` containing the runtime.
//! Callers should locate binaries as follows:
//!
//! - **macOS / Linux**: `D/bin/node`, `D/bin/npm`, `D/bin/npx`
//!   (this matches the real layout inside Node's official `.tar.gz` release).
//! - **Windows**: `D/node.exe`, `D/npm.cmd`, `D/npx.cmd`
//!   (this matches the real layout inside Node's official `.zip` release —
//!   unlike the unix tarball, the Windows zip has no `bin/` subdirectory).
//!
//! No longer wired into `run_project` now that projects run inside a Docker
//! container (which brings its own Node via the `node:*-slim` base image
//! rather than a host-managed runtime); kept here, unused, as a tested
//! reference/fallback implementation rather than deleted.
#![allow(dead_code)]

use crate::types::{AppError, AppResult};
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// Node.js's own naming for the current OS/CPU architecture, as used in its
/// dist download URLs (e.g. `https://nodejs.org/dist/v18.17.0/node-v18.17.0-darwin-arm64.tar.gz`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct NodePlatform {
    os: &'static str,
    arch: &'static str,
    ext: &'static str,
}

/// Detects the current OS/arch and maps it to Node.js's naming scheme.
fn detect_node_platform() -> AppResult<NodePlatform> {
    detect_node_platform_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// Pure mapping from Rust's `std::env::consts::OS`/`ARCH` values to Node.js's
/// dist naming. Extracted so it can be unit-tested without any I/O.
fn detect_node_platform_for(os: &str, arch: &str) -> AppResult<NodePlatform> {
    let node_os = match os {
        "macos" => "darwin",
        "linux" => "linux",
        "windows" => "win",
        other => return Err(AppError::Runtime(format!("unsupported operating system: {other}"))),
    };
    let node_arch = match arch {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => return Err(AppError::Runtime(format!("unsupported CPU architecture: {other}"))),
    };
    let ext = if node_os == "win" { "zip" } else { "tar.gz" };
    Ok(NodePlatform { os: node_os, arch: node_arch, ext })
}

#[derive(Debug, Deserialize)]
struct NodeIndexEntry {
    version: String,
    #[serde(default)]
    lts: LtsField,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum LtsField {
    Bool(bool),
    Name(String),
}

impl Default for LtsField {
    fn default() -> Self {
        LtsField::Bool(false)
    }
}

fn is_lts(field: &LtsField) -> bool {
    matches!(field, LtsField::Name(_)) || matches!(field, LtsField::Bool(true))
}

/// True for a fully-specified semver like "18.17.0" (exactly 3 numeric dot-separated parts).
fn is_full_version(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

/// Parses a (possibly `v`-prefixed) semver string into a comparable tuple.
fn parse_semver(v: &str) -> Option<(u64, u64, u64)> {
    let v = v.trim_start_matches('v');
    let mut parts = v.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    Some((major, minor, patch))
}

async fn fetch_index() -> AppResult<Vec<NodeIndexEntry>> {
    let resp = reqwest::get("https://nodejs.org/dist/index.json")
        .await
        .map_err(|e| AppError::Runtime(format!("failed to fetch node.js release index: {e}")))?;

    if !resp.status().is_success() {
        return Err(AppError::Runtime(format!(
            "node.js release index request failed with status {}",
            resp.status()
        )));
    }

    resp.json::<Vec<NodeIndexEntry>>()
        .await
        .map_err(|e| AppError::Runtime(format!("failed to parse node.js release index: {e}")))
}

/// Resolves a version specifier (`None`, `"lts"`, a bare major like `"18"`, or
/// a full version like `"18.17.0"`) into a concrete full version string
/// (without a leading `v`).
async fn resolve_version(version: Option<&str>) -> AppResult<String> {
    let spec = version.unwrap_or("lts").trim();
    let spec = spec.strip_prefix('v').unwrap_or(spec);

    if is_full_version(spec) {
        return Ok(spec.to_string());
    }

    let index = fetch_index().await?;

    if spec.eq_ignore_ascii_case("lts") {
        let best = index
            .iter()
            .filter(|e| is_lts(&e.lts))
            .max_by_key(|e| parse_semver(&e.version).unwrap_or((0, 0, 0)))
            .ok_or_else(|| AppError::Runtime("no LTS releases found in node.js release index".to_string()))?;
        return Ok(best.version.trim_start_matches('v').to_string());
    }

    if !spec.is_empty() && spec.chars().all(|c| c.is_ascii_digit()) {
        let prefix = format!("v{spec}.");
        let best = index
            .iter()
            .filter(|e| e.version.starts_with(&prefix))
            .max_by_key(|e| parse_semver(&e.version).unwrap_or((0, 0, 0)))
            .ok_or_else(|| AppError::Runtime(format!("no node.js releases found for major version {spec}")))?;
        return Ok(best.version.trim_start_matches('v').to_string());
    }

    Err(AppError::Runtime(format!("unrecognized node.js version specifier: {spec}")))
}

/// Ensures a Node.js runtime matching `version` (e.g. "18.17.0", "18", "lts",
/// or `None` for latest LTS) is downloaded and extracted under the app's data
/// directory, returning the path to the directory containing the `node` (and
/// `npm`/`npx`) executables for the current OS/arch.
///
/// See the module-level doc comment for the exact executable-path convention.
pub async fn ensure_node(version: Option<&str>, app_data_dir: &Path) -> AppResult<PathBuf> {
    let platform = detect_node_platform()?;
    let resolved = resolve_version(version).await?;

    let dest = app_data_dir
        .join("node-runtimes")
        .join(format!("v{resolved}-{}-{}", platform.os, platform.arch));

    let node_bin_marker = if platform.os == "win" {
        dest.join("node.exe")
    } else {
        dest.join("bin").join("node")
    };

    if node_bin_marker.is_file() {
        return Ok(dest);
    }

    let archive_name = format!("node-v{resolved}-{}-{}", platform.os, platform.arch);
    let url = format!("https://nodejs.org/dist/v{resolved}/{archive_name}.{}", platform.ext);

    let response = reqwest::get(&url)
        .await
        .map_err(|e| AppError::Runtime(format!("failed to download node.js from {url}: {e}")))?;

    let response = response
        .error_for_status()
        .map_err(|e| AppError::Runtime(format!("node.js download from {url} returned an error status: {e}")))?;

    let bytes = response
        .bytes()
        .await
        .map_err(|e| AppError::Runtime(format!("failed to read node.js archive body from {url}: {e}")))?;

    // Clear out any partial/stale attempt, then recreate a clean destination.
    if dest.exists() {
        std::fs::remove_dir_all(&dest)
            .map_err(|e| AppError::Runtime(format!("failed to clear stale runtime dir {}: {e}", dest.display())))?;
    }
    std::fs::create_dir_all(&dest)
        .map_err(|e| AppError::Runtime(format!("failed to create runtime dir {}: {e}", dest.display())))?;

    let extraction_result = if platform.ext == "zip" {
        extract_zip(&bytes, &dest, &archive_name)
    } else {
        extract_tar_gz(&bytes, &dest, &archive_name)
    };

    if let Err(e) = extraction_result {
        // Don't leave a half-extracted directory around masquerading as valid.
        let _ = std::fs::remove_dir_all(&dest);
        return Err(e);
    }

    if !node_bin_marker.is_file() {
        let _ = std::fs::remove_dir_all(&dest);
        return Err(AppError::Runtime(format!(
            "node executable not found at {} after extracting {archive_name}",
            node_bin_marker.display()
        )));
    }

    Ok(dest)
}

/// Extracts a Node.js `.tar.gz` archive into `dest`, stripping the single
/// top-level directory (`{top_level_prefix}/...`) that Node's tarballs wrap
/// everything in, so `dest` ends up containing `bin/`, `include/`, etc. directly.
fn extract_tar_gz(bytes: &[u8], dest: &Path, top_level_prefix: &str) -> AppResult<()> {
    let decoder = flate2::read::GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|e| AppError::Runtime(format!("failed to read tar entries: {e}")))?;

    let prefix = format!("{top_level_prefix}/");

    for entry in entries {
        let mut entry = entry.map_err(|e| AppError::Runtime(format!("failed to read a tar entry: {e}")))?;
        let path = entry
            .path()
            .map_err(|e| AppError::Runtime(format!("invalid tar entry path: {e}")))?
            .to_path_buf();

        let relative = match path.strip_prefix(&prefix) {
            Ok(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => continue, // the top-level dir entry itself, or something unexpected
        };

        let out_path = dest.join(&relative);
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| AppError::Runtime(format!("failed to create dir {}: {e}", parent.display())))?;
        }

        entry
            .unpack(&out_path)
            .map_err(|e| AppError::Runtime(format!("failed to extract {} from tar archive: {e}", out_path.display())))?;
    }

    Ok(())
}

/// Extracts a Node.js `.zip` archive into `dest`, stripping the single
/// top-level directory that Node's zips wrap everything in.
fn extract_zip(bytes: &[u8], dest: &Path, top_level_prefix: &str) -> AppResult<()> {
    let reader = std::io::Cursor::new(bytes);
    let mut archive =
        zip::ZipArchive::new(reader).map_err(|e| AppError::Runtime(format!("failed to read zip archive: {e}")))?;

    let prefix = format!("{top_level_prefix}/");

    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|e| AppError::Runtime(format!("failed to read zip entry {i}: {e}")))?;

        let name = file.name().replace('\\', "/");
        let relative = match name.strip_prefix(&prefix) {
            Some(rest) if !rest.is_empty() => rest.to_string(),
            _ => continue,
        };

        let out_path = dest.join(&relative);

        if file.is_dir() {
            std::fs::create_dir_all(&out_path)
                .map_err(|e| AppError::Runtime(format!("failed to create dir {}: {e}", out_path.display())))?;
            continue;
        }

        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| AppError::Runtime(format!("failed to create dir {}: {e}", parent.display())))?;
        }

        let mut out_file = std::fs::File::create(&out_path)
            .map_err(|e| AppError::Runtime(format!("failed to create file {}: {e}", out_path.display())))?;
        std::io::copy(&mut file, &mut out_file)
            .map_err(|e| AppError::Runtime(format!("failed to write extracted file {}: {e}", out_path.display())))?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_known_platforms_to_node_naming() {
        let p = detect_node_platform_for("macos", "aarch64").unwrap();
        assert_eq!((p.os, p.arch, p.ext), ("darwin", "arm64", "tar.gz"));

        let p = detect_node_platform_for("macos", "x86_64").unwrap();
        assert_eq!((p.os, p.arch, p.ext), ("darwin", "x64", "tar.gz"));

        let p = detect_node_platform_for("linux", "x86_64").unwrap();
        assert_eq!((p.os, p.arch, p.ext), ("linux", "x64", "tar.gz"));

        let p = detect_node_platform_for("linux", "aarch64").unwrap();
        assert_eq!((p.os, p.arch, p.ext), ("linux", "arm64", "tar.gz"));

        let p = detect_node_platform_for("windows", "x86_64").unwrap();
        assert_eq!((p.os, p.arch, p.ext), ("win", "x64", "zip"));

        let p = detect_node_platform_for("windows", "aarch64").unwrap();
        assert_eq!((p.os, p.arch, p.ext), ("win", "arm64", "zip"));
    }

    #[test]
    fn rejects_unknown_platforms() {
        assert!(detect_node_platform_for("plan9", "x86_64").is_err());
        assert!(detect_node_platform_for("linux", "riscv64").is_err());
        assert!(detect_node_platform_for("freebsd", "x86_64").is_err());
    }

    #[test]
    fn detects_full_version_strings() {
        assert!(is_full_version("18.17.0"));
        assert!(is_full_version("6.0.0"));
        assert!(!is_full_version("18"));
        assert!(!is_full_version("18.17"));
        assert!(!is_full_version("lts"));
        assert!(!is_full_version("18.17.0.1"));
        assert!(!is_full_version(""));
    }

    #[test]
    fn parses_semver_tuples() {
        assert_eq!(parse_semver("v18.17.0"), Some((18, 17, 0)));
        assert_eq!(parse_semver("18.17.0"), Some((18, 17, 0)));
        assert_eq!(parse_semver("not-a-version"), None);
    }

    #[test]
    fn lts_field_detection() {
        assert!(!is_lts(&LtsField::Bool(false)));
        assert!(is_lts(&LtsField::Name("Hydrogen".to_string())));
        assert!(is_lts(&LtsField::Bool(true)));
    }
}
