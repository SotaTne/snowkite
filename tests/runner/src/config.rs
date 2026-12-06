//! Suite manifest (`tests/suites.toml`) and centralized repository/cache path resolution.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct SuitesManifest {
    pub pw: PwSuiteConfig,
    pub wpt: WptSuiteConfig,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PwSuiteConfig {
    pub repo: String,
    pub tag: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WptSuiteConfig {
    pub repo: String,
}

/// Resolved repository paths and parsed `tests/suites.toml` manifest shared across commands.
#[derive(Debug, Clone)]
pub struct SuiteConfig {
    repo_root: PathBuf,
    manifest: SuitesManifest,
}

impl SuiteConfig {
    pub fn load() -> Result<Self, String> {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .ok_or_else(|| "failed to resolve Snowkite repository root".to_string())?;
        let manifest_path = repo_root.join("tests/suites.toml");
        let raw = fs::read_to_string(&manifest_path)
            .map_err(|e| format!("failed to read {}: {e}", manifest_path.display()))?;
        let manifest: SuitesManifest = toml::from_str(&raw)
            .map_err(|e| format!("failed to parse {}: {e}", manifest_path.display()))?;
        Ok(Self {
            repo_root,
            manifest,
        })
    }

    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    pub fn pw(&self) -> &PwSuiteConfig {
        &self.manifest.pw
    }

    pub fn wpt(&self) -> &WptSuiteConfig {
        &self.manifest.wpt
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_repo_suites_toml() {
        let cfg = SuiteConfig::load().unwrap();
        assert!(!cfg.pw().repo.is_empty());
        assert!(!cfg.pw().tag.is_empty());
        assert!(!cfg.wpt().repo.is_empty());
    }
}
