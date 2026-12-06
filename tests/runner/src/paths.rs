//! Centralized repository, vendor metadata, and cache path resolution for test suites.

use std::path::{Path, PathBuf};

/// Resolved paths shared across all suite commands (`pw`, `wpt`, `pptr`, ...).
#[derive(Debug, Clone)]
pub struct SuitePaths {
    repo_root: PathBuf,
}

impl SuitePaths {
    pub fn discover() -> Result<Self, String> {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .ok_or_else(|| "failed to resolve Snowkite repository root".to_string())?;
        Ok(Self { repo_root })
    }

    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    /// Upstream read-only metadata directory under `vendor/tests/<suite>`.
    pub fn vendor_suite_dir(&self, suite: &str) -> PathBuf {
        self.repo_root.join("vendor/tests").join(suite)
    }

    /// Suite cache directory under `tests/.cache/<name>`, optionally overridden by `env_var`.
    pub fn cache_dir(&self, name: &str, env_var: Option<&str>) -> PathBuf {
        if let Some(var) = env_var {
            if let Ok(val) = std::env::var(var) {
                if !val.trim().is_empty() {
                    return PathBuf::from(val);
                }
            }
        }
        self.repo_root.join("tests/.cache").join(name)
    }

    /// Per-suite output directory under `tests/.cache/<suite>-results`.
    pub fn results_dir(&self, suite: &str) -> PathBuf {
        self.repo_root
            .join("tests/.cache")
            .join(format!("{suite}-results"))
    }
}
