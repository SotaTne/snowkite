//! Python 3 execution helpers shared across Python-backed test tooling (e.g. `wpt serve`).

use std::fs::File;
use std::path::Path;
use std::process::Stdio;

use tokio::process::{Child, Command as AsyncCommand};

/// Spawn a background `python3 <args...>` process in `cwd`, redirecting stdout
/// and stderr to `log_path` and terminating the child when dropped.
///
/// The child leads a new process group, which the processes it forks join, so the
/// caller can stop all of them with [`signal_process_group`](super::process::signal_process_group).
/// Dropping the child kills only the child itself.
pub fn spawn_python_logged(cwd: &Path, args: &[&str], log_path: &Path) -> Result<Child, String> {
    let stdout_log = File::create(log_path)
        .map_err(|e| format!("failed to create {}: {e}", log_path.display()))?;
    let stderr_log = stdout_log
        .try_clone()
        .map_err(|e| format!("failed to clone log handle: {e}"))?;

    let mut command = AsyncCommand::new("python3");
    #[cfg(unix)]
    command.process_group(0);
    command
        .current_dir(cwd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_log))
        .stderr(Stdio::from(stderr_log))
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("failed to start `python3 {}`: {e}", args.join(" ")))
}
