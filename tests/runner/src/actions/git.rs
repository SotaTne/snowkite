//! Git clone, commit fetch, and patch-application helpers shared across suite setups.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::actions::fs as xfs;
use crate::actions::process::run_checked;

/// List all `*.patch` files in `patch_dir` sorted lexicographically.
pub fn list_patches(patch_dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !patch_dir.exists() {
        return Err(format!(
            "patches not found at {}; run `cargo xtask sync` first",
            patch_dir.display()
        ));
    }
    let mut patches: Vec<PathBuf> = fs::read_dir(patch_dir)
        .map_err(|e| format!("failed to read {}: {e}", patch_dir.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("patch"))
        .collect();
    patches.sort();
    Ok(patches)
}

/// Return the 40-character `HEAD` commit SHA of `repo_dir`, or `None` if unavailable.
pub fn head_sha(repo_dir: &Path) -> Option<String> {
    if !repo_dir.exists() {
        return None;
    }
    let out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(repo_dir)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!sha.is_empty()).then_some(sha)
}

/// Shallow-clone a single tag (`--depth=1 --single-branch`) into `dest`.
pub fn clone_tag(
    log_tag: &str,
    repo: &str,
    git_tag: &str,
    dest: &Path,
    cwd: &Path,
) -> Result<(), String> {
    println!(
        "[{log_tag}] cloning {repo} @ {git_tag} (depth=1) -> {}",
        dest.display()
    );
    run_checked(
        log_tag,
        "git",
        &[
            "clone",
            "--depth=1",
            "--branch",
            git_tag,
            "--single-branch",
            repo,
            &dest.to_string_lossy(),
        ],
        cwd,
    )
}

/// Initialize (if needed) and shallow-fetch a pinned 40-char commit SHA into `dest`.
pub fn fetch_commit(
    log_tag: &str,
    repo: &str,
    sha: &str,
    dest: &Path,
    cwd: &Path,
) -> Result<(), String> {
    let short = &sha[..sha.len().min(12)];
    println!(
        "[{log_tag}] fetching {repo} @ {short} (depth=1) -> {}",
        dest.display()
    );
    if !dest.exists() {
        if let Some(parent) = dest.parent() {
            xfs::ensure_dir(parent)?;
        }
        run_checked(
            log_tag,
            "git",
            &["init", "--quiet", &dest.to_string_lossy()],
            cwd,
        )?;
        run_checked(log_tag, "git", &["remote", "add", "origin", repo], dest)?;
    }
    run_checked(log_tag, "git", &["fetch", "--depth=1", "origin", sha], dest)?;
    run_checked(
        log_tag,
        "git",
        &["checkout", "--quiet", "--force", "FETCH_HEAD"],
        dest,
    )
}

/// Apply a series of git patch files to `repo_dir`.
pub fn apply_patches(log_tag: &str, patches: &[PathBuf], repo_dir: &Path) -> Result<(), String> {
    for patch in patches {
        let name = patch.file_name().and_then(|n| n.to_str()).unwrap_or("");
        println!("[{log_tag}] applying {name}");
        run_checked(
            log_tag,
            "git",
            &["apply", "--whitespace=nowarn", &patch.to_string_lossy()],
            repo_dir,
        )?;
    }
    Ok(())
}
