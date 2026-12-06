//! Node.js / npm execution helpers shared across JS-backed test suites.

use std::path::Path;
use std::process::ExitStatus;

use tokio::process::Command as AsyncCommand;

use crate::actions::process::run_checked;

/// Run `npm ci` in `cwd`.
pub fn npm_ci(log_tag: &str, cwd: &Path) -> Result<(), String> {
    println!("[{log_tag}] npm ci");
    run_checked(log_tag, "npm", &["ci"], cwd)
}

/// Run `npm run <script>` in `cwd`.
pub fn npm_run(log_tag: &str, script: &str, cwd: &Path) -> Result<(), String> {
    println!("[{log_tag}] npm run {script}");
    run_checked(log_tag, "npm", &["run", script], cwd)
}

/// Spawn `node <args...>` asynchronously in `cwd` with the given environment overrides.
pub async fn run_node(
    cwd: &Path,
    args: &[String],
    envs: &[(&str, &str)],
) -> Result<ExitStatus, String> {
    let mut cmd = AsyncCommand::new("node");
    cmd.current_dir(cwd)
        .args(args)
        .env("NPM_TOKEN", std::env::var("NPM_TOKEN").unwrap_or_default());
    for &(key, val) in envs {
        cmd.env(key, val);
    }
    cmd.status()
        .await
        .map_err(|e| format!("failed to launch `node`: {e}"))
}
