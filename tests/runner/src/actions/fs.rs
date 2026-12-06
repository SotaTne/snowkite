//! Filesystem helpers shared across suite setup and execution commands.

use std::fs;
use std::path::Path;

/// Create `dir` (and any missing parents) with a contextual error message.
pub fn ensure_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("failed to create {}: {e}", dir.display()))
}

/// Remove `dir` if it exists, then ensure its parent directory exists.
pub fn reset_dir(dir: &Path) -> Result<(), String> {
    if dir.exists() {
        fs::remove_dir_all(dir).map_err(|e| format!("failed to remove {}: {e}", dir.display()))?;
    }
    if let Some(parent) = dir.parent() {
        ensure_dir(parent)?;
    }
    Ok(())
}
