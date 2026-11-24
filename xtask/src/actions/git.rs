use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::process::{run_cmd, run_cmd_env};

const SYNTHETIC_DATE: &str = "2026-01-01T00:00:00Z";

/// Fetch `tag` from `repo` into `target_dir` and return its exact 40-char commit SHA.
pub fn fetch_tag(repo: &str, tag: &str, target_dir: &Path) -> Result<String, String> {
    if !target_dir.join(".git").exists() {
        if target_dir.exists() {
            fs::remove_dir_all(target_dir)
                .map_err(|e| format!("failed to remove stale cache: {e}"))?;
        }
        run_cmd(
            "git",
            &[
                "clone",
                "--depth",
                "1",
                "--branch",
                tag,
                repo,
                target_dir.to_str().unwrap(),
            ],
            None,
        )?;
    } else {
        run_cmd(
            "git",
            &["fetch", "--depth", "1", "origin", "tag", tag],
            Some(target_dir),
        )?;
        run_cmd("git", &["checkout", "-f", "FETCH_HEAD"], Some(target_dir))?;
    }
    rev_parse_head(target_dir)
}

pub fn rev_parse_head(dir: &Path) -> Result<String, String> {
    let output = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(dir)
        .output()
        .map_err(|e| format!("failed to spawn `git rev-parse HEAD`: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "`git rev-parse HEAD` failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub fn init_base(dir: &Path, tag: &str) -> Result<(), String> {
    run_cmd("git", &["init", "-q"], Some(dir))?;
    run_cmd("git", &["config", "user.name", "Snowkite Sync"], Some(dir))?;
    run_cmd(
        "git",
        &["config", "user.email", "sync@snowkite.local"],
        Some(dir),
    )?;
    run_cmd("git", &["add", "-A"], Some(dir))?;
    run_cmd_env(
        "git",
        &["commit", "-q", "-m", tag],
        Some(dir),
        &[
            ("GIT_AUTHOR_DATE", SYNTHETIC_DATE),
            ("GIT_COMMITTER_DATE", SYNTHETIC_DATE),
        ],
    )?;
    run_cmd("git", &["tag", tag], Some(dir))
}

pub fn apply_patches(dir: &Path, patches: &[PathBuf]) -> Result<(), String> {
    if patches.is_empty() {
        return Ok(());
    }
    let mut args = vec!["am", "-q", "--3way", "--keep-cr"];
    let patch_strs: Vec<String> = patches
        .iter()
        .map(|p| p.to_str().unwrap().to_string())
        .collect();
    for s in &patch_strs {
        args.push(s);
    }
    run_cmd_env(
        "git",
        &args,
        Some(dir),
        &[("GIT_COMMITTER_DATE", SYNTHETIC_DATE)],
    )
}

pub fn format_patches(repo_dir: &Path, base_tag: &str, out_dir: &Path) -> Result<(), String> {
    let range = format!("{base_tag}..HEAD");
    run_cmd(
        "git",
        &[
            "format-patch",
            "--no-signature",
            "--zero-commit",
            &range,
            "-o",
            out_dir.to_str().unwrap(),
        ],
        Some(repo_dir),
    )
}
