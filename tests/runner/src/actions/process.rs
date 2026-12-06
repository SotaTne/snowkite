//! Reusable subprocess helpers for suite setup commands.

use std::path::Path;
use std::process::Command;

/// Run an external command with inherited stdio and return an error on non-zero exit.
pub fn run_checked(tag: &str, cmd: &str, args: &[&str], cwd: &Path) -> Result<(), String> {
    let status = Command::new(cmd)
        .args(args)
        .current_dir(cwd)
        .env("NPM_TOKEN", std::env::var("NPM_TOKEN").unwrap_or_default())
        .status()
        .map_err(|e| format!("[{tag}] failed to run `{cmd}`: {e}"))?;
    if !status.success() {
        return Err(format!(
            "[{tag}] `{cmd} {}` failed with status {status}",
            args.join(" ")
        ));
    }
    Ok(())
}
