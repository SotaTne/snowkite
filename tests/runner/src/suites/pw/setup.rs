//! Playwright cache checkout, patch application, build, and stamp verification.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::PwSuiteConfig;
use crate::infra::{fs as xfs, git, node, stamp};

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PwStamp {
    tag: String,
    #[serde(rename = "patchesSha256")]
    patches_sha256: String,
}

/// Ensure `pw_dir` contains the pinned Playwright tag with Snowkite's patches applied
/// and built. Returns `true` if the existing cache matched the stamp and was reused.
pub fn ensure_setup(
    root: &Path,
    pw_cfg: &PwSuiteConfig,
    pw_dir: &Path,
    patch_dir: &Path,
    force: bool,
) -> Result<bool, String> {
    let patches = git::list_patches(patch_dir)?;
    let expected = PwStamp {
        tag: pw_cfg.tag.clone(),
        patches_sha256: stamp::hash_files(&patches)?,
    };
    let cli_path = pw_dir.join("packages/playwright/cli.js");

    if !force && cli_path.exists() && stamp::matches(pw_dir, &expected) {
        return Ok(true);
    }
    if !force && cli_path.exists() {
        println!("[pw-setup] stamp mismatch (tag or patches changed) — rebuilding cache");
    }

    xfs::reset_dir(pw_dir)?;
    git::clone_tag("pw-setup", &pw_cfg.repo, &pw_cfg.tag, pw_dir, root)?;
    git::apply_patches("pw-setup", &patches, pw_dir)?;
    node::npm_ci("pw-setup", pw_dir)?;
    node::npm_run("pw-setup", "build", pw_dir)?;

    stamp::write(pw_dir, &expected)?;
    println!(
        "[pw-setup] ready: playwright {} in {}",
        pw_cfg.tag,
        pw_dir.display()
    );
    Ok(false)
}
