//! Reusable subprocess helpers for suite setup commands.

use std::path::Path;
use std::process::{Command, Stdio};

/// Send `signal` (a name such as `INT` or `KILL`) to every process in the process
/// group `pgid`, through `kill(1)`. A group with no processes left is not an error.
pub fn signal_process_group(pgid: u32, signal: &str) {
    let _ = Command::new("kill")
        .args(["-s", signal, "--", &format!("-{pgid}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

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
