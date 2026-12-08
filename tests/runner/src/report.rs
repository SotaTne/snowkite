//! Strongly typed suite report models with Serde JSON and composable [`ToMarkdown`] support.

pub mod merge;
pub mod shard;
pub mod summarize;

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::fmt;
use std::ops::AddAssign;

use serde::{Deserialize, Serialize};

use crate::infra::output::{self, Align, MarkdownTable, ToMarkdown};

pub use shard::{ShardRun, ShardRuns};

/// Typed suite identifier serialized as lowercase in JSON reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SuiteKind {
    Pw,
    Wpt,
}

impl SuiteKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::Pw => "PW",
            Self::Wpt => "WPT",
        }
    }

    pub fn primary_label(self) -> &'static str {
        match self {
            Self::Pw => "Tests",
            Self::Wpt => "Files",
        }
    }

    pub fn group_heading(self) -> &'static str {
        match self {
            Self::Pw => "By Group",
            Self::Wpt => "By Area",
        }
    }
}

impl fmt::Display for SuiteKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pw => f.write_str("pw"),
            Self::Wpt => f.write_str("wpt"),
        }
    }
}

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

    pub fn pass_rate(&self) -> String {
        let total = self.total();
        if total == 0 {
            "-".to_string()
        } else {
            format!("{:.1}%", (self.passed as f64 / total as f64) * 100.0)
        }
    }

    pub fn table_row(&self, label: impl Into<String>) -> [String; 7] {
        [
            label.into(),
            self.passed.to_string(),
            self.failed.to_string(),
            self.timed_out.to_string(),
            self.skipped.to_string(),
            self.total().to_string(),
            self.pass_rate(),
        ]
    }
}

impl AddAssign<&Self> for CountSummary {
    fn add_assign(&mut self, rhs: &Self) {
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

/// Top-level summary Markdown table combining primary and optional subtest counts.
pub struct OverallTable<'a> {
    primary_label: &'a str,
    summary: &'a CountSummary,
    subtests: Option<&'a CountSummary>,
}

impl<'a> OverallTable<'a> {
    pub fn new(
        suite: SuiteKind,
        summary: &'a CountSummary,
        subtests: Option<&'a CountSummary>,
    ) -> Self {
        Self {
            primary_label: suite.primary_label(),
            summary,
            subtests,
        }
    }
}

impl ToMarkdown for OverallTable<'_> {
    fn to_markdown(&self) -> String {
        let mut table = MarkdownTable::new(&[
            ("Metric", Align::Left),
            ("Passed", Align::Right),
            ("Failed", Align::Right),
            ("Timeout", Align::Right),
            ("Skip", Align::Right),
            ("Total", Align::Right),
            ("Pass Rate", Align::Right),
        ]);
        table.push_row(self.summary.table_row(self.primary_label));
        if let Some(sub) = self.subtests {
            table.push_row(sub.table_row("Subtests"));
        }
        table.to_markdown()
    }
}

/// Breakdown entry for a logical group inside a suite (e.g. WPT top-level area).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupReport {
    pub summary: CountSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtests: Option<CountSummary>,
}

impl GroupReport {
    pub fn merge(&mut self, rhs: &Self) {
        self.summary += &rhs.summary;
        if let Some(sub) = &rhs.subtests {
            *self.subtests.get_or_insert_with(CountSummary::default) += sub;
        }
    }
}

/// Ordered per-group breakdown serialized transparently as a JSON map and rendered as a table.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GroupBreakdown(BTreeMap<String, GroupReport>);

impl GroupBreakdown {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn entry(&mut self, name: String) -> &mut GroupReport {
        self.0.entry(name).or_default()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &GroupReport)> {
        self.0.iter()
    }

    pub fn merge_entry(&mut self, name: &str, group: &GroupReport) {
        self.0.entry(name.to_string()).or_default().merge(group);
    }

    pub fn section_markdown(&self, heading: &str) -> String {
        if self.is_empty() {
            String::new()
        } else {
            format!("### {heading}\n\n{}", self.to_markdown())
        }
    }

    #[cfg(test)]
    pub fn get(&self, name: &str) -> Option<&GroupReport> {
        self.0.get(name)
    }
}

impl ToMarkdown for GroupBreakdown {
    fn to_markdown(&self) -> String {
        if self.0.is_empty() {
            return String::new();
        }

        let mut entries: Vec<(&String, &GroupReport)> = self.0.iter().collect();
        entries.sort_by_key(|(name, group)| {
            let sub_passed = group.subtests.as_ref().map_or(0, |s| s.passed);
            (
                Reverse(group.summary.passed),
                Reverse(sub_passed),
                name.as_str(),
            )
        });

        let has_subtests = entries.iter().any(|(_, g)| g.subtests.is_some());
        if has_subtests {
            let mut table = MarkdownTable::new(&[
                ("Group", Align::Left),
                ("Pass", Align::Right),
                ("Total", Align::Right),
                ("Pass Rate", Align::Right),
                ("Subtests Pass", Align::Right),
                ("Subtests Total", Align::Right),
                ("Subtest Rate", Align::Right),
            ]);
            for (name, group) in entries {
                let sub = group.subtests.as_ref();
                let s_passed = sub.map_or(0, |s| s.passed);
                let s_total = sub.map_or(0, CountSummary::total);
                let s_rate = sub.map_or_else(|| "-".to_string(), CountSummary::pass_rate);
                table.push_row([
                    format!("`{name}`"),
                    group.summary.passed.to_string(),
                    group.summary.total().to_string(),
                    group.summary.pass_rate(),
                    s_passed.to_string(),
                    s_total.to_string(),
                    s_rate,
                ]);
            }
            table.to_markdown()
        } else {
            let mut table = MarkdownTable::new(&[
                ("Group", Align::Left),
                ("Passed", Align::Right),
                ("Failed", Align::Right),
                ("Timeout", Align::Right),
                ("Skip", Align::Right),
                ("Total", Align::Right),
                ("Pass Rate", Align::Right),
            ]);
            for (name, group) in entries {
                table.push_row(group.summary.table_row(format!("`{name}`")));
            }
            table.to_markdown()
        }
    }
}

/// Suite-agnostic JSON report emitted by `--json-out` across all runners (`pw`, `wpt`, ...).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuiteReport {
    pub suite: SuiteKind,
    #[serde(flatten)]
    pub run: ShardRun,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtests: Option<CountSummary>,
    #[serde(default, skip_serializing_if = "GroupBreakdown::is_empty")]
    pub groups: GroupBreakdown,
}

impl ToMarkdown for SuiteReport {
    fn to_markdown(&self) -> String {
        let overall =
            OverallTable::new(self.suite, &self.run.summary, self.subtests.as_ref()).to_markdown();
        output::join_sections([
            format!("## {} Summary", self.suite.title()),
            self.run.meta_markdown(),
            overall,
            self.groups.section_markdown(self.suite.group_heading()),
        ])
    }
}

pub(crate) fn format_duration(duration_ms: u64) -> String {
    let total_tenths = duration_ms.saturating_add(50) / 100;
    let mins = total_tenths / 600;
    let rem_tenths = total_tenths % 600;
    let whole_secs = rem_tenths / 10;
    let frac = rem_tenths % 10;
    if mins == 0 {
        format!("{whole_secs}.{frac}s")
    } else {
        format!("{mins}m {whole_secs:02}.{frac}s")
    }
}

#[cfg(test)]
mod tests {
    use crate::selection::ShardSpec;

    use super::*;

    #[test]
    fn suite_kind_serializes_as_lowercase_and_round_trips() {
        let pw_json = serde_json::to_string(&SuiteKind::Pw).unwrap();
        let wpt_json = serde_json::to_string(&SuiteKind::Wpt).unwrap();
        assert_eq!(pw_json, "\"pw\"");
        assert_eq!(wpt_json, "\"wpt\"");
        assert_eq!(
            serde_json::from_str::<SuiteKind>(&pw_json).unwrap(),
            SuiteKind::Pw
        );
        assert_eq!(
            serde_json::from_str::<SuiteKind>(&wpt_json).unwrap(),
            SuiteKind::Wpt
        );
    }

    #[test]
    fn suite_report_flattens_shard_run_and_omits_empty_sections() {
        let report = SuiteReport {
            suite: SuiteKind::Pw,
            run: ShardRun {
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
            },
            subtests: None,
            groups: GroupBreakdown::default(),
        };

        let json = serde_json::to_string(&report).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["suite"], "pw");
        assert_eq!(value["shard"]["index"], 1);
        assert_eq!(value["jobs"], 4);
        assert_eq!(value["duration_ms"], 1500);
        assert_eq!(value["summary"]["passed"], 10);
        assert!(value.get("run").is_none());
        assert!(value.get("subtests").is_none());
        assert!(value.get("groups").is_none());

        let parsed: SuiteReport = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, report);

        let md = report.to_markdown();
        assert!(md.contains("## PW Summary"));
        assert!(md.contains("**Shard:** 1/4"));
        assert!(md.contains("| Tests | 10 | 2 | 1 | 3 | 16 | 62.5% |"));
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
        summary += &extra;
        assert_eq!(summary.total(), 14);
        assert_eq!(summary.pass_rate(), "50.0%");
        assert_eq!(
            summary.to_string(),
            "PASS=7 FAIL=3 TIMEOUT=1 SKIP=2 (total 14)"
        );
    }

    #[test]
    fn group_breakdown_sorts_by_passed_and_renders_with_or_without_subtests() {
        let mut without_sub = GroupBreakdown::default();
        without_sub.merge_entry(
            "alpha",
            &GroupReport {
                summary: CountSummary {
                    passed: 1,
                    failed: 2,
                    ..Default::default()
                },
                subtests: None,
            },
        );
        without_sub.merge_entry(
            "beta",
            &GroupReport {
                summary: CountSummary {
                    passed: 5,
                    failed: 0,
                    ..Default::default()
                },
                subtests: None,
            },
        );
        let md_no_sub = without_sub.to_markdown();
        let beta_pos = md_no_sub.find("`beta`").unwrap();
        let alpha_pos = md_no_sub.find("`alpha`").unwrap();
        assert!(beta_pos < alpha_pos);
        assert!(md_no_sub.contains("| `beta` | 5 | 0 | 0 | 0 | 5 | 100.0% |"));

        let mut with_sub = GroupBreakdown::default();
        with_sub.merge_entry(
            "dom",
            &GroupReport {
                summary: CountSummary {
                    passed: 2,
                    failed: 1,
                    ..Default::default()
                },
                subtests: Some(CountSummary {
                    passed: 10,
                    failed: 2,
                    ..Default::default()
                }),
            },
        );
        let md_sub = with_sub.to_markdown();
        assert!(md_sub.contains("| `dom` | 2 | 3 | 66.7% | 10 | 12 | 83.3% |"));
    }
}
