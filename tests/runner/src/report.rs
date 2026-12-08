//! Unified suite summary counters and machine-readable JSON report format.

pub mod summarize;

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::infra::fs as xfs;
use crate::selection::ShardSpec;

/// Outcome counters shared across top-level suite runs, subtests, and logical groups.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountSummary {
    pub passed: usize,
    pub failed: usize,
    #[serde(default)]
    pub timed_out: usize,
    #[serde(default)]
    pub skipped: usize,
    #[serde(default)]
    pub other: usize,
}

impl CountSummary {
    pub fn total(&self) -> usize {
        self.passed + self.failed + self.timed_out + self.skipped + self.other
    }

    pub fn add_assign(&mut self, rhs: &Self) {
        self.passed += rhs.passed;
        self.failed += rhs.failed;
        self.timed_out += rhs.timed_out;
        self.skipped += rhs.skipped;
        self.other += rhs.other;
    }
}

impl fmt::Display for CountSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "PASS={} FAIL={} TIMEOUT={} SKIP={} (total {})",
            self.passed,
            self.failed,
            self.timed_out,
            self.skipped,
            self.total()
        )
    }
}

/// Breakdown entry for a logical group inside a suite (e.g. WPT top-level area).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupReport {
    pub summary: CountSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtests: Option<CountSummary>,
}

/// Suite-agnostic JSON report emitted by `--json-out` across all runners (`pw`, `wpt`, ...).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuiteReport {
    pub suite: String,
    pub shard: Option<ShardSpec>,
    pub jobs: usize,
    pub duration_ms: u64,
    pub summary: CountSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtests: Option<CountSummary>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<String, GroupReport>,
}

/// Read and deserialize a [`SuiteReport`] from `path`.
pub fn read_json(path: &Path) -> Result<SuiteReport, String> {
    let raw =
        fs::read_to_string(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    serde_json::from_str(&raw)
        .map_err(|e| format!("invalid suite report JSON in {}: {e}", path.display()))
}

/// Serialize `report` as pretty-printed JSON and write it to `path`.
pub fn write_json(path: &Path, report: &SuiteReport) -> Result<(), String> {
    let label = format!("{} report", report.suite);
    write_pretty_json(path, report, &label)
}

pub(crate) fn write_pretty_json<T: Serialize>(
    path: &Path,
    value: &T,
    label: &str,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            xfs::ensure_dir(parent)?;
        }
    }
    let json = serde_json::to_string_pretty(value)
        .map_err(|e| format!("failed to serialize {label} JSON: {e}"))?;
    fs::write(path, json).map_err(|e| format!("failed to write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suite_report_omits_optional_sections_when_empty() {
        let report = SuiteReport {
            suite: "pw".to_string(),
            shard: Some(ShardSpec { index: 1, total: 4 }),
            jobs: 4,
            duration_ms: 1500,
            summary: CountSummary {
                passed: 10,
                failed: 2,
                timed_out: 1,
                skipped: 3,
                other: 0,
            },
            subtests: None,
            groups: BTreeMap::new(),
        };

        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains("\"subtests\""));
        assert!(!json.contains("\"groups\""));

        let parsed: SuiteReport = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, report);
    }

    #[test]
    fn count_summary_accumulates_computes_total_and_formats() {
        let mut summary = CountSummary {
            passed: 3,
            failed: 1,
            timed_out: 0,
            skipped: 2,
            other: 0,
        };
        let extra = CountSummary {
            passed: 4,
            failed: 2,
            timed_out: 1,
            skipped: 0,
            other: 1,
        };
        summary.add_assign(&extra);
        assert_eq!(summary.total(), 14);
        assert_eq!(
            summary.to_string(),
            "PASS=7 FAIL=3 TIMEOUT=1 SKIP=2 (total 14)"
        );
    }
}
