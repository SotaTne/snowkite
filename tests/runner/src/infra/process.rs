//! Reusable subprocess helpers for suite setup commands.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Once;
use std::time::{Duration, Instant};

/// Send `signal` (a name such as `INT` or `KILL`) to every process in the process
/// group `pgid`, through `kill(1)`. A group with no processes left is not an error.
pub fn signal_process_group(pgid: u32, signal: &str) {
    let _ = Command::new("kill")
        .args(["-s", signal, "--", &format!("-{pgid}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Whether any process of the process group `pgid` is still there.
pub fn process_group_alive(pgid: u32) -> bool {
    Command::new("kill")
        .args(["-0", "--", &format!("-{pgid}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Stop every process of the group `pgid`: SIGINT, then SIGKILL for whatever is left
/// after `grace`.
pub fn stop_process_group(pgid: u32, grace: Duration) {
    signal_process_group(pgid, "INT");
    let deadline = Instant::now() + grace;
    while process_group_alive(pgid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    signal_process_group(pgid, "KILL");
}

/// The process group to stop when the runner is interrupted; 0 for none.
static GROUP_TO_STOP: AtomicU32 = AtomicU32::new(0);

/// Stop the process group `pgid` (as [`stop_process_group`] does) if the runner gets
/// SIGINT or SIGTERM, until [`forget_group_on_signal`].
///
/// A child in its own process group does not get the SIGINT a terminal sends for
/// Ctrl-C, and nothing stops it when the runner is killed, so without this it would
/// outlive the runner. A dedicated thread waits for the signal, so it is handled even
/// while the runner's own thread is busy.
pub fn stop_group_on_signal(pgid: u32, grace: Duration) {
    GROUP_TO_STOP.store(pgid, Ordering::SeqCst);
    static WATCHER: Once = Once::new();
    WATCHER.call_once(|| spawn_signal_watcher(grace));
}

/// Undo [`stop_group_on_signal`] once the group has been stopped.
pub fn forget_group_on_signal() {
    GROUP_TO_STOP.store(0, Ordering::SeqCst);
}

#[cfg(unix)]
fn spawn_signal_watcher(grace: Duration) {
    use tokio::signal::unix::{signal, SignalKind};

    let spawned = std::thread::Builder::new()
        .name("signal-watcher".to_string())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            let exit_code = rt.block_on(async {
                let (Ok(mut interrupt), Ok(mut terminate)) = (
                    signal(SignalKind::interrupt()),
                    signal(SignalKind::terminate()),
                ) else {
                    return None;
                };
                // The conventional status of a process ended by the signal.
                tokio::select! {
                    _ = interrupt.recv() => Some(130),
                    _ = terminate.recv() => Some(143),
                }
            });
            let Some(exit_code) = exit_code else {
                return;
            };
            let pgid = GROUP_TO_STOP.load(Ordering::SeqCst);
            if pgid != 0 {
                eprintln!("[runner] interrupted: stopping process group {pgid}");
                stop_process_group(pgid, grace);
            }
            std::process::exit(exit_code);
        });
    if let Err(e) = spawned {
        eprintln!("[runner] could not watch for interrupts: {e}");
    }
}

#[cfg(not(unix))]
fn spawn_signal_watcher(_grace: Duration) {}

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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;

    #[test]
    fn stop_process_group_ends_a_group_that_ignores_sigint() {
        // A parent that ignores SIGINT and leaves a child behind, as a `wpt serve`
        // started with SIGINT ignored leaves its subservers.
        let mut child = Command::new("sh")
            .args(["-c", "trap '' INT; sleep 60 & sleep 60"])
            .process_group(0)
            .spawn()
            .unwrap();
        let pgid = child.id();
        assert!(process_group_alive(pgid));

        stop_process_group(pgid, Duration::from_millis(200));
        let _ = child.wait();

        // A killed orphan lingers as a zombie until its new parent reaps it.
        let deadline = Instant::now() + Duration::from_secs(5);
        while process_group_alive(pgid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            !process_group_alive(pgid),
            "group {pgid} outlived stop_process_group"
        );
    }
}
