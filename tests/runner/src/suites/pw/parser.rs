//! Playwright native JSON reporter parser -> unified [`CountSummary`].

use serde::Deserialize;

use crate::report::CountSummary;

#[derive(Debug, Deserialize)]
struct PlaywrightReport {
    #[serde(default)]
    suites: Vec<ReportSuite>,
}

#[derive(Debug, Deserialize)]
struct ReportSuite {
    #[serde(default)]
    specs: Vec<ReportSpec>,
    #[serde(default)]
    suites: Vec<ReportSuite>,
}

#[derive(Debug, Deserialize)]
struct ReportSpec {
    #[serde(default)]
    tests: Vec<ReportTest>,
}

#[derive(Debug, Deserialize)]
struct ReportTest {
    #[serde(default)]
    status: String,
    #[serde(default)]
    results: Vec<ReportResult>,
}

#[derive(Debug, Deserialize)]
struct ReportResult {
    #[serde(default)]
    status: String,
}

pub fn summarize_report(raw: &str) -> Result<CountSummary, String> {
    let report: PlaywrightReport =
        serde_json::from_str(raw).map_err(|e| format!("invalid Playwright JSON report: {e}"))?;
    let mut summary = CountSummary::default();
    for suite in &report.suites {
        walk_suite(suite, &mut summary);
    }
    Ok(summary)
}

fn walk_suite(suite: &ReportSuite, summary: &mut CountSummary) {
    for spec in &suite.specs {
        for test in &spec.tests {
            let status = test
                .results
                .last()
                .map(|r| r.status.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(test.status.as_str());
            match status {
                "passed" | "expected" => summary.passed += 1,
                "timedOut" => summary.timed_out += 1,
                "skipped" => summary.skipped += 1,
                "failed" | "unexpected" => summary.failed += 1,
                _ => summary.other += 1,
            }
        }
    }
    for child in &suite.suites {
        walk_suite(child, summary);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_summary_counts_nested_suites() {
        let raw = r#"{
            "suites": [{
                "specs": [{"tests": [{"results": [{"status": "passed"}]}]}],
                "suites": [{
                    "specs": [{
                        "tests": [
                            {"results": [{"status": "failed"}]},
                            {"results": [{"status": "timedOut"}]},
                            {"status": "skipped", "results": []}
                        ]
                    }]
                }]
            }]
        }"#;
        let summary = summarize_report(raw).unwrap();
        assert_eq!(
            summary,
            CountSummary {
                passed: 1,
                failed: 1,
                timed_out: 1,
                skipped: 1,
                other: 0,
            }
        );
        assert_eq!(
            summary.to_string(),
            "PASS=1 FAIL=1 TIMEOUT=1 SKIP=1 (total 4)"
        );
    }
}
