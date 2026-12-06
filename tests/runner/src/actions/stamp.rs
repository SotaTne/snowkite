//! Content-hashed stamp caching shared across external test suite setups.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Serialize;
use sha2::{Digest, Sha256};

const STAMP_FILE: &str = ".snowkite-stamp.json";

/// Compute a deterministic SHA-256 hex digest over a sorted list of files
/// (including both filename and file contents).
pub fn hash_files(files: &[PathBuf]) -> Result<String, String> {
    let mut hasher = Sha256::new();
    for path in files {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("non-UTF-8 filename: {}", path.display()))?;
        let bytes =
            fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        hasher.update(name.as_bytes());
        hasher.update([0]);
        hasher.update(&bytes);
        hasher.update([0]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Return `true` if `cache_dir/.snowkite-stamp.json` deserializes to `expected`.
pub fn matches<T: DeserializeOwned + PartialEq>(cache_dir: &Path, expected: &T) -> bool {
    let Ok(raw) = fs::read_to_string(cache_dir.join(STAMP_FILE)) else {
        return false;
    };
    serde_json::from_str::<T>(&raw)
        .map(|current| &current == expected)
        .unwrap_or(false)
}

/// Persist `stamp` to `cache_dir/.snowkite-stamp.json`.
pub fn write<T: Serialize>(cache_dir: &Path, stamp: &T) -> Result<(), String> {
    let path = cache_dir.join(STAMP_FILE);
    let serialized = serde_json::to_string_pretty(stamp)
        .map_err(|e| format!("failed to serialize stamp: {e}"))?;
    fs::write(&path, format!("{serialized}\n"))
        .map_err(|e| format!("failed to write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_files_is_deterministic_and_sensitive_to_changes() {
        let dir = std::env::temp_dir().join(format!("snowkite-stamp-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let p = dir.join("0001.patch");
        fs::write(&p, b"patch-v1").unwrap();
        let h1 = hash_files(std::slice::from_ref(&p)).unwrap();
        let h2 = hash_files(std::slice::from_ref(&p)).unwrap();
        assert_eq!(h1, h2);

        fs::write(&p, b"patch-v2").unwrap();
        let h3 = hash_files(std::slice::from_ref(&p)).unwrap();
        assert_ne!(h1, h3);

        let _ = fs::remove_dir_all(&dir);
    }
}
