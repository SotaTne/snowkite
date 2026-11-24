use std::fs;
use std::path::{Path, PathBuf};

use super::process::run_cmd;

/// Split `<crate>-<version>` at the first `-` followed by an ASCII digit.
pub fn split_crate_dir(name: &str) -> Option<(&str, &str)> {
    let bytes = name.as_bytes();
    for i in 0..bytes.len().saturating_sub(1) {
        if bytes[i] == b'-' && bytes[i + 1].is_ascii_digit() {
            return Some((&name[..i], &name[i + 1..]));
        }
    }
    None
}

pub fn download_crate(
    crate_name: &str,
    version: &str,
    cache_dir: &Path,
) -> Result<PathBuf, String> {
    let tarball = cache_dir.join(format!("{crate_name}-{version}.crate"));
    if !tarball.exists() {
        let url =
            format!("https://static.crates.io/crates/{crate_name}/{crate_name}-{version}.crate");
        println!("    Downloading {crate_name} {version}");
        run_cmd(
            "curl",
            &["-fsSL", "-o", tarball.to_str().unwrap(), &url],
            None,
        )?;
    }
    Ok(tarball)
}

pub fn extract_crate(tarball: &Path, dest_dir: &Path) -> Result<(), String> {
    run_cmd(
        "tar",
        &[
            "-xzf",
            tarball.to_str().unwrap(),
            "-C",
            dest_dir.to_str().unwrap(),
        ],
        None,
    )
}

/// Prevent Cargo from walking up from `vendor/crates/<crate>` into Snowkite's root workspace.
pub fn stamp_empty_workspace(crate_dir: &Path) -> Result<(), String> {
    let manifest = crate_dir.join("Cargo.toml");
    let content = fs::read_to_string(&manifest)
        .map_err(|e| format!("failed to read {}: {e}", manifest.display()))?;
    if !content.contains("\n[workspace]") && !content.starts_with("[workspace]") {
        let updated = format!("{content}\n[workspace]\n");
        fs::write(&manifest, updated)
            .map_err(|e| format!("failed to write {}: {e}", manifest.display()))?;
    }
    Ok(())
}
