//! Filesystem helpers shared across suite setup, execution, and output writers.

use std::fs;
use std::path::Path;

/// Create `dir` (and any missing parents) with a contextual error message.
pub fn ensure_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("failed to create {}: {e}", dir.display()))
}

/// Ensure the parent directory of `path` exists (no-op if `path` has no non-empty parent).
pub fn ensure_parent_dir(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            ensure_dir(parent)?;
        }
    }
    Ok(())
}

/// Remove `dir` if it exists, then ensure its parent directory exists.
pub fn reset_dir(dir: &Path) -> Result<(), String> {
    if dir.exists() {
        fs::remove_dir_all(dir).map_err(|e| format!("failed to remove {}: {e}", dir.display()))?;
    }
    ensure_parent_dir(dir)
}
