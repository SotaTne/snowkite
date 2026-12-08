//! Serde-backed typed JSON file I/O.

use std::fs;
use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::infra::fs as xfs;

/// Typed JSON file reader/writer backed by Serde.
#[derive(Debug, Clone)]
pub struct JsonFile {
    path: PathBuf,
}

impl JsonFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn read<T: DeserializeOwned>(&self) -> Result<T, String> {
        let raw = fs::read_to_string(&self.path)
            .map_err(|e| format!("failed to read {}: {e}", self.path.display()))?;
        serde_json::from_str(&raw)
            .map_err(|e| format!("invalid JSON in {}: {e}", self.path.display()))
    }

    pub fn write<T: Serialize>(&self, data: &T) -> Result<(), String> {
        xfs::ensure_parent_dir(&self.path)?;
        let mut json = serde_json::to_string_pretty(data)
            .map_err(|e| format!("failed to serialize JSON for {}: {e}", self.path.display()))?;
        json.push('\n');
        fs::write(&self.path, json)
            .map_err(|e| format!("failed to write {}: {e}", self.path.display()))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde::{Deserialize, Serialize};

    use super::*;

    static NEXT_TMP_ID: AtomicUsize = AtomicUsize::new(0);

    #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct SamplePayload {
        count: usize,
        label: String,
    }

    #[test]
    fn json_file_round_trips_typed_struct() {
        let seq = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("snowkite-json-test-{}-{seq}", std::process::id()));
        let path = dir.join("nested/report.json");
        let payload = SamplePayload {
            count: 42,
            label: "wpt".to_string(),
        };

        JsonFile::new(&path).write(&payload).unwrap();
        let read_back: SamplePayload = JsonFile::new(&path).read().unwrap();
        assert_eq!(read_back, payload);

        let _ = fs::remove_dir_all(&dir);
    }
}
