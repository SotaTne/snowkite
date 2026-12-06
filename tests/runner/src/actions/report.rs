//! Shared test-run summary counters and formatting across suites.

use std::fmt;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ReportSummary {
    pub passed: usize,
    pub failed: usize,
    pub timed_out: usize,
    pub skipped: usize,
    pub other: usize,
}

impl ReportSummary {
    pub fn total(&self) -> usize {
        self.passed + self.failed + self.timed_out + self.skipped + self.other
    }
}

impl fmt::Display for ReportSummary {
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
