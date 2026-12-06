//! Local `wpt serve` HTTP server lifecycle (localhost-bound, no `/etc/hosts` edits required).

use std::fs::{self, File};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use snowkite_io::{HttpRequest, HttpTransport};
use snowkite_io_std::ReqwestTransport;
use tokio::process::{Child, Command as AsyncCommand};
use tokio::time::sleep;
use url::Url;

use crate::actions::fs as xfs;

const DEFAULT_BASE_URL: &str = "http://localhost:8000";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const POLL_INTERVAL: Duration = Duration::from_millis(250);

const LOCALHOST_WPT_CONFIG: &str = r#"{
  "browser_host": "localhost",
  "alternate_hosts": {
    "alt": "127.0.0.1"
  },
  "check_subdomains": false
}
"#;

/// A running WPT HTTP server — either launched via `python3 wpt serve` or attached
/// to an external `SNOWKITE_WPT_BASE` URL.
pub struct WptServer {
    base_url: String,
    external: bool,
    child: Option<Child>,
}

impl WptServer {
    /// Start `python3 wpt serve --no-h2 --config <config_path>` inside `wpt_dir`,
    /// or attach to `SNOWKITE_WPT_BASE` if set in the environment.
    pub async fn start(wpt_dir: &Path, work_dir: &Path) -> Result<Self, String> {
        if let Ok(external_base) = std::env::var("SNOWKITE_WPT_BASE") {
            let trimmed = external_base.trim().trim_end_matches('/').to_string();
            if !trimmed.is_empty() {
                return Ok(Self {
                    base_url: trimmed,
                    external: true,
                    child: None,
                });
            }
        }

        xfs::ensure_dir(work_dir)?;
        let config_path = work_dir.join("wpt-config.json");
        fs::write(&config_path, LOCALHOST_WPT_CONFIG)
            .map_err(|e| format!("failed to write {}: {e}", config_path.display()))?;

        let log_path = work_dir.join("wpt-serve.log");
        let stdout_log = File::create(&log_path)
            .map_err(|e| format!("failed to create {}: {e}", log_path.display()))?;
        let stderr_log = stdout_log
            .try_clone()
            .map_err(|e| format!("failed to clone log handle: {e}"))?;

        let mut child = AsyncCommand::new("python3")
            .current_dir(wpt_dir)
            .args(["wpt", "serve", "--no-h2", "--config"])
            .arg(&config_path)
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout_log))
            .stderr(Stdio::from(stderr_log))
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("failed to start `python3 wpt serve`: {e}"))?;

        let transport =
            ReqwestTransport::new().map_err(|e| format!("failed to build HTTP client: {e}"))?;
        let probe_url = Url::parse(&format!("{DEFAULT_BASE_URL}/resources/testharness.js"))
            .map_err(|e| format!("invalid probe URL: {e}"))?;
        let deadline = Instant::now() + STARTUP_TIMEOUT;

        loop {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!(
                    "`python3 wpt serve` exited early ({status}); see {}",
                    log_path.display()
                ));
            }
            if let Ok(resp) = transport
                .send(HttpRequest::get(probe_url.clone(), None))
                .await
            {
                if resp.status.is_success() {
                    return Ok(Self {
                        base_url: DEFAULT_BASE_URL.to_string(),
                        external: false,
                        child: Some(child),
                    });
                }
            }
            if Instant::now() >= deadline {
                let _ = child.kill().await;
                return Err(format!(
                    "`python3 wpt serve` did not become ready at {probe_url} within {}s; see {}",
                    STARTUP_TIMEOUT.as_secs(),
                    log_path.display()
                ));
            }
            sleep(POLL_INTERVAL).await;
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn is_external(&self) -> bool {
        self.external
    }

    pub async fn stop(mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
}
