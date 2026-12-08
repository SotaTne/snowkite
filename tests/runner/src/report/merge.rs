//! Pure typed aggregation of sharded [`SuiteReport`]s with compositional [`ToMarkdown`].

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::infra::output::{self, Align, MarkdownTable, ToMarkdown};
use crate::report::{
    format_duration, CountSummary, GroupBreakdown, OverallTable, SuiteKind, SuiteReport,
};
use crate::selection::ShardSpec;

/// Shard reception completeness and missing shard indices.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShardCoverage {
    pub received: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<usize>,
}

impl ShardCoverage {
    pub fn label(&self) -> String {
        match self.expected {
            Some(expected) => format!("{}/{expected}", self.received),
            None => format!("{}", self.received),
        }
    }
}

impl ToMarkdown for ShardCoverage {
    fn to_markdown(&self) -> String {
        if self.missing.is_empty() {
            return String::new();
        }
        let missing_list: Vec<String> = self.missing.iter().map(ToString::to_string).collect();
        let expected = self.expected.unwrap_or(self.received);
        format!(
            "> [!WARNING]\n> Missing shard report(s): {} (received {}/{} shards).",
            missing_list.join(", "),
            self.received,
            expected
        )
    }
}

struct ShardCoverageAccumulator {
    expected_total: Option<usize>,
    seen: BTreeSet<usize>,
    all_have_shards: bool,
}

impl Default for ShardCoverageAccumulator {
    fn default() -> Self {
        Self {
            expected_total: None,
            seen: BTreeSet::new(),
            all_have_shards: true,
        }
    }
}

impl ShardCoverageAccumulator {
    fn record(&mut self, shard: Option<ShardSpec>) -> Result<(), String> {
        match shard {
            Some(shard) => {
                if shard.total == 0 || shard.index == 0 || shard.index > shard.total {
                    return Err(format!("invalid shard `{shard}` in report"));
                }
                match self.expected_total {
                    Some(prev) if prev != shard.total => {
                        return Err(format!(
                            "inconsistent shard total: expected {prev}, found {} in shard {shard}",
                            shard.total
                        ));
                    }
                    None => self.expected_total = Some(shard.total),
                    _ => {}
                }
                if !self.seen.insert(shard.index) {
                    return Err(format!("duplicate shard {shard}"));
                }
            }
            None => {
                self.all_have_shards = false;
            }
        }
        Ok(())
    }

    fn finish(self, received: usize) -> ShardCoverage {
        let (expected, missing) = match (self.all_have_shards, self.expected_total) {
            (true, Some(total)) => {
                let missing = (1..=total).filter(|idx| !self.seen.contains(idx)).collect();
                (Some(total), missing)
            }
            _ => (None, Vec::new()),
        };
        ShardCoverage {
            received,
            expected,
            missing,
        }
    }
}

/// Wall-clock and cumulative compute durations across shards.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DurationSummary {
    pub wall_ms: u64,
    pub total_ms: u64,
}

impl DurationSummary {
    pub fn record(&mut self, duration_ms: u64) {
        self.wall_ms = self.wall_ms.max(duration_ms);
        self.total_ms = self.total_ms.saturating_add(duration_ms);
    }
}

/// Execution summary for a single shard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShardTiming {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shard: Option<ShardSpec>,
    pub jobs: usize,
    pub duration_ms: u64,
    pub summary: CountSummary,
}

/// Sorted list of shard execution timings serialized transparently as a JSON array.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ShardTimings(Vec<ShardTiming>);

impl ShardTimings {
    #[cfg(test)]
    pub fn as_slice(&self) -> &[ShardTiming] {
        &self.0
    }
}

impl ToMarkdown for ShardTimings {
    fn to_markdown(&self) -> String {
        if self.0.len() <= 1 {
            return String::new();
        }
        let mut table = MarkdownTable::new(&[
            ("Shard", Align::Left),
            ("Jobs", Align::Right),
            ("Passed / Total", Align::Right),
            ("Timeout", Align::Right),
            ("Duration", Align::Right),
        ]);
        for timing in &self.0 {
            let shard_str = timing
                .shard
                .map(|s| s.to_string())
                .unwrap_or_else(|| "-".to_string());
            table.push_row([
                shard_str,
                timing.jobs.to_string(),
                format!("{} / {}", timing.summary.passed, timing.summary.total()),
                timing.summary.timed_out.to_string(),
                format_duration(timing.duration_ms),
            ]);
        }
        format!(
            "<details>\n<summary>Shard timings ({} shards)</summary>\n\n{}\n\n</details>",
            self.0.len(),
            table.to_markdown()
        )
    }
}

/// Aggregated report across all received shards for a single suite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedSuiteReport {
    pub suite: SuiteKind,
    pub coverage: ShardCoverage,
    pub duration: DurationSummary,
    pub summary: CountSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtests: Option<CountSummary>,
    #[serde(default, skip_serializing_if = "GroupBreakdown::is_empty")]
    pub groups: GroupBreakdown,
    pub shards: ShardTimings,
}

impl MergedSuiteReport {
    /// Validate and merge per-shard [`SuiteReport`] entries into a [`MergedSuiteReport`].
    pub fn merge(reports: &[SuiteReport]) -> Result<Self, String> {
        let Some(first) = reports.first() else {
            return Err("no report files provided".to_string());
        };
        let suite = first.suite;

        let mut coverage = ShardCoverageAccumulator::default();
        let mut duration = DurationSummary::default();
        let mut summary = CountSummary::default();
        let mut subtests: Option<CountSummary> = None;
        let mut groups = GroupBreakdown::default();
        let mut shards = Vec::with_capacity(reports.len());

        for report in reports {
            if report.suite != suite {
                return Err(format!(
                    "mismatched suite kind: expected `{suite}`, found `{}`",
                    report.suite
                ));
            }
            coverage.record(report.shard)?;

            summary += &report.summary;
            if let Some(sub) = &report.subtests {
                *subtests.get_or_insert_with(CountSummary::default) += sub;
            }
            for (name, group) in report.groups.iter() {
                groups.merge_entry(name, group);
            }

            duration.record(report.duration_ms);
            shards.push(ShardTiming {
                shard: report.shard,
                jobs: report.jobs,
                duration_ms: report.duration_ms,
                summary: report.summary.clone(),
            });
        }

        shards.sort_by_key(|entry| entry.shard.map(|s| s.index).unwrap_or(0));

        Ok(Self {
            suite,
            coverage: coverage.finish(reports.len()),
            duration,
            summary,
            subtests,
            groups,
            shards: ShardTimings(shards),
        })
    }
}

impl ToMarkdown for MergedSuiteReport {
    fn to_markdown(&self) -> String {
        let meta = format!(
            "- **Shards:** {} | **Wall time:** {} | **Total compute:** {}",
            self.coverage.label(),
            format_duration(self.duration.wall_ms),
            format_duration(self.duration.total_ms),
        );
        let overall =
            OverallTable::new(self.suite, &self.summary, self.subtests.as_ref()).to_markdown();

        output::join_sections([
            format!("## {} Summary", self.suite.title()),
            self.coverage.to_markdown(),
            meta,
            overall,
            self.groups.section_markdown(self.suite.group_heading()),
            self.shards.to_markdown(),
        ])
    }
}

#[cfg(test)]
mod tests {
    use crate::report::GroupReport;

    use super::*;

    fn count(passed: usize, failed: usize, timed_out: usize, skipped: usize) -> CountSummary {
        CountSummary {
            passed,
            failed,
            timed_out,
            skipped,
            other: 0,
        }
    }

    fn wpt_shard_report(
        index: usize,
        total: usize,
        duration_ms: u64,
        dom_pass: usize,
        dom_fail: usize,
        xhr_pass: usize,
        xhr_fail: usize,
    ) -> SuiteReport {
        let mut groups = GroupBreakdown::default();
        *groups.entry("dom".to_string()) = GroupReport {
            summary: count(dom_pass, dom_fail, 0, 0),
            subtests: Some(count(dom_pass * 2, dom_fail * 2, 0, 0)),
        };
        *groups.entry("xhr".to_string()) = GroupReport {
            summary: count(xhr_pass, xhr_fail, 1, 0),
            subtests: Some(count(xhr_pass * 3, xhr_fail * 2, 0, 0)),
        };
        SuiteReport {
            suite: SuiteKind::Wpt,
            shard: Some(ShardSpec { index, total }),
            jobs: 4,
            duration_ms,
            summary: count(dom_pass + xhr_pass, dom_fail + xhr_fail, 1, 0),
            subtests: Some(count(
                dom_pass * 2 + xhr_pass * 3,
                dom_fail * 2 + xhr_fail * 2,
                0,
                0,
            )),
            groups,
        }
    }

    #[test]
    fn merge_combines_wpt_shards_and_sorts_timings() {
        let r2 = wpt_shard_report(2, 2, 12_500, 3, 2, 4, 1);
        let r1 = wpt_shard_report(1, 2, 18_200, 5, 1, 2, 3);

        let merged = MergedSuiteReport::merge(&[r2, r1]).unwrap();
        assert_eq!(merged.suite, SuiteKind::Wpt);
        assert_eq!(merged.coverage.received, 2);
        assert_eq!(merged.coverage.expected, Some(2));
        assert!(merged.coverage.missing.is_empty());
        assert_eq!(merged.duration.wall_ms, 18_200);
        assert_eq!(merged.duration.total_ms, 30_700);
        assert_eq!(merged.summary, count(14, 7, 2, 0));
        assert_eq!(merged.subtests, Some(count(34, 14, 0, 0)));
        assert_eq!(merged.groups.get("dom").unwrap().summary, count(8, 3, 0, 0));
        assert_eq!(merged.groups.get("xhr").unwrap().summary, count(6, 4, 2, 0));
        assert_eq!(
            merged
                .shards
                .as_slice()
                .iter()
                .map(|s| s.shard.unwrap().index)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
    }

    #[test]
    fn merge_detects_missing_shards_and_renders_warning() {
        let r1 = wpt_shard_report(1, 4, 5_000, 1, 1, 1, 0);
        let r3 = wpt_shard_report(3, 4, 6_000, 2, 0, 0, 1);

        let merged = MergedSuiteReport::merge(&[r1, r3]).unwrap();
        assert_eq!(merged.coverage.received, 2);
        assert_eq!(merged.coverage.expected, Some(4));
        assert_eq!(merged.coverage.missing, vec![2, 4]);

        let md = merged.to_markdown();
        assert!(md.contains("> [!WARNING]"));
        assert!(md.contains("Missing shard report(s): 2, 4 (received 2/4 shards)."));
        assert!(md.contains("## WPT Summary"));
        assert!(md.contains("| Files |"));
        assert!(md.contains("| Subtests |"));
        assert!(md.contains("### By Area"));
        assert!(md.contains("<summary>Shard timings (2 shards)</summary>"));
    }

    #[test]
    fn merge_rejects_invalid_combinations() {
        assert!(MergedSuiteReport::merge(&[]).is_err());

        let wpt = wpt_shard_report(1, 2, 1000, 1, 0, 0, 0);
        let pw = SuiteReport {
            suite: SuiteKind::Pw,
            shard: Some(ShardSpec { index: 2, total: 2 }),
            jobs: 2,
            duration_ms: 500,
            summary: count(1, 0, 0, 0),
            subtests: None,
            groups: GroupBreakdown::default(),
        };
        assert!(MergedSuiteReport::merge(&[wpt.clone(), pw]).is_err());

        let wrong_total = wpt_shard_report(2, 4, 1000, 1, 0, 0, 0);
        assert!(MergedSuiteReport::merge(&[wpt.clone(), wrong_total]).is_err());

        let duplicate = wpt_shard_report(1, 2, 1000, 1, 0, 0, 0);
        assert!(MergedSuiteReport::merge(&[wpt, duplicate]).is_err());
    }

    #[test]
    fn merged_pw_report_to_markdown_omits_optional_sections() {
        let pw = SuiteReport {
            suite: SuiteKind::Pw,
            shard: None,
            jobs: 4,
            duration_ms: 65_200,
            summary: count(97, 35, 2, 2),
            subtests: None,
            groups: GroupBreakdown::default(),
        };
        let merged = MergedSuiteReport::merge(&[pw]).unwrap();
        let md = merged.to_markdown();

        assert!(md.contains("## PW Summary"));
        assert!(md.contains("**Wall time:** 1m 05.2s"));
        assert!(md.contains("| Tests | 97 | 35 | 2 | 2 | 136 | 71.3% |"));
        assert!(!md.contains("| Subtests |"));
        assert!(!md.contains("### By "));
        assert!(!md.contains("Shard timings"));
        assert!(!md.contains("[!WARNING]"));
    }

    #[test]
    fn merged_report_serde_round_trip() {
        let r1 = wpt_shard_report(1, 2, 3_000, 2, 1, 1, 0);
        let r2 = wpt_shard_report(2, 2, 4_000, 1, 2, 2, 1);
        let merged = MergedSuiteReport::merge(&[r1, r2]).unwrap();

        let json = serde_json::to_string_pretty(&merged).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();

        assert_eq!(value["suite"], "wpt");
        assert!(value["coverage"].is_object());
        assert!(value["duration"].is_object());
        assert!(value["groups"].is_object());
        assert!(value["shards"].is_array());

        let round_trip: MergedSuiteReport = serde_json::from_str(&json).unwrap();
        assert_eq!(round_trip, merged);
    }
}
