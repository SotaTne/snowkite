//! Merge sharded [`SuiteReport`] files and render GitHub-flavored Markdown summaries.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::process::ExitCode;

use serde::{Deserialize, Serialize};

use crate::cli::SummarizeArgs;
use crate::infra::fs as xfs;
use crate::report::{self, CountSummary, GroupReport, SuiteReport};
use crate::selection::ShardSpec;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShardTiming {
    pub shard: Option<ShardSpec>,
    pub jobs: usize,
    pub duration_ms: u64,
    pub passed: usize,
    pub failed: usize,
    pub timed_out: usize,
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedSuiteReport {
    pub suite: String,
    pub shards_received: usize,
    pub shards_expected: Option<usize>,
    pub missing_shards: Vec<usize>,
    pub wall_duration_ms: u64,
    pub total_duration_ms: u64,
    pub summary: CountSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtests: Option<CountSummary>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<String, GroupReport>,
    pub shards: Vec<ShardTiming>,
}

pub fn run(args: SummarizeArgs) -> Result<ExitCode, String> {
    let mut reports = Vec::with_capacity(args.inputs.len());
    for path in &args.inputs {
        reports.push(report::read_json(path)?);
    }

    let merged = merge_reports(&reports)?;
    let markdown = render_markdown(&merged);

    if let Some(json_path) = &args.json_out {
        report::write_pretty_json(json_path, &merged, "merged summary")?;
    }

    if let Some(md_path) = &args.markdown_out {
        if let Some(parent) = md_path.parent() {
            if !parent.as_os_str().is_empty() {
                xfs::ensure_dir(parent)?;
            }
        }
        let body = if markdown.ends_with('\n') {
            markdown.clone()
        } else {
            format!("{markdown}\n")
        };
        if args.append_markdown {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(md_path)
                .map_err(|e| format!("failed to open {} for append: {e}", md_path.display()))?;
            file.write_all(body.as_bytes())
                .map_err(|e| format!("failed to append {}: {e}", md_path.display()))?;
        } else {
            fs::write(md_path, body)
                .map_err(|e| format!("failed to write {}: {e}", md_path.display()))?;
        }
    }

    let shard_note = match merged.shards_expected {
        Some(expected) => format!("{}/{expected} shards", merged.shards_received),
        None => format!("{} shard(s)", merged.shards_received),
    };
    println!(
        "[summarize] {}: {} ({shard_note}, wall {})",
        merged.suite,
        merged.summary,
        format_duration(merged.wall_duration_ms)
    );
    if args.markdown_out.is_none() && args.json_out.is_none() {
        println!("\n{markdown}");
    }

    Ok(ExitCode::SUCCESS)
}

pub fn merge_reports(reports: &[SuiteReport]) -> Result<MergedSuiteReport, String> {
    let Some(first) = reports.first() else {
        return Err("no report files provided".to_string());
    };
    let suite = first.suite.clone();

    let mut expected_total: Option<usize> = None;
    let mut seen_shards: BTreeSet<usize> = BTreeSet::new();
    let mut all_have_shards = true;

    let mut summary = CountSummary::default();
    let mut subtests: Option<CountSummary> = None;
    let mut groups: BTreeMap<String, GroupReport> = BTreeMap::new();
    let mut wall_duration_ms = 0u64;
    let mut total_duration_ms = 0u64;
    let mut shards = Vec::with_capacity(reports.len());

    for report in reports {
        if report.suite != suite {
            return Err(format!(
                "mismatched suite name: expected `{suite}`, found `{}`",
                report.suite
            ));
        }

        match report.shard {
            Some(shard) => {
                if shard.total == 0 || shard.index == 0 || shard.index > shard.total {
                    return Err(format!("invalid shard `{shard}` in report"));
                }
                match expected_total {
                    Some(prev) if prev != shard.total => {
                        return Err(format!(
                            "inconsistent shard total: expected {prev}, found {} in shard {shard}",
                            shard.total
                        ));
                    }
                    None => expected_total = Some(shard.total),
                    _ => {}
                }
                if !seen_shards.insert(shard.index) {
                    return Err(format!("duplicate shard {shard}"));
                }
            }
            None => {
                all_have_shards = false;
            }
        }

        summary.add_assign(&report.summary);
        if let Some(sub) = &report.subtests {
            subtests
                .get_or_insert_with(CountSummary::default)
                .add_assign(sub);
        }

        for (name, group) in &report.groups {
            let entry = groups.entry(name.clone()).or_default();
            entry.summary.add_assign(&group.summary);
            if let Some(sub) = &group.subtests {
                entry
                    .subtests
                    .get_or_insert_with(CountSummary::default)
                    .add_assign(sub);
            }
        }

        wall_duration_ms = wall_duration_ms.max(report.duration_ms);
        total_duration_ms = total_duration_ms.saturating_add(report.duration_ms);
        shards.push(ShardTiming {
            shard: report.shard,
            jobs: report.jobs,
            duration_ms: report.duration_ms,
            passed: report.summary.passed,
            failed: report.summary.failed,
            timed_out: report.summary.timed_out,
            total: report.summary.total(),
        });
    }

    shards.sort_by_key(|entry| entry.shard.map(|s| s.index).unwrap_or(0));

    let (shards_expected, missing_shards) = match (all_have_shards, expected_total) {
        (true, Some(total)) => {
            let missing = (1..=total)
                .filter(|idx| !seen_shards.contains(idx))
                .collect();
            (Some(total), missing)
        }
        _ => (None, Vec::new()),
    };

    Ok(MergedSuiteReport {
        suite,
        shards_received: reports.len(),
        shards_expected,
        missing_shards,
        wall_duration_ms,
        total_duration_ms,
        summary,
        subtests,
        groups,
        shards,
    })
}

pub fn render_markdown(merged: &MergedSuiteReport) -> String {
    let mut out = String::new();
    let is_wpt = merged.suite == "wpt";
    let primary_label = if is_wpt { "Files" } else { "Tests" };
    let group_heading = if is_wpt { "By Area" } else { "By Group" };
    let group_col = if is_wpt { "Area" } else { "Group" };

    let _ = writeln!(out, "## {} Summary\n", merged.suite.to_ascii_uppercase());

    if !merged.missing_shards.is_empty() {
        let missing_list: Vec<String> = merged
            .missing_shards
            .iter()
            .map(ToString::to_string)
            .collect();
        let expected = merged.shards_expected.unwrap_or(merged.shards_received);
        let _ = writeln!(out, "> [!WARNING]");
        let _ = writeln!(
            out,
            "> Missing shard report(s): {} (received {}/{} shards).\n",
            missing_list.join(", "),
            merged.shards_received,
            expected
        );
    }

    let shards_label = match merged.shards_expected {
        Some(expected) => format!("{}/{expected}", merged.shards_received),
        None => format!("{}", merged.shards_received),
    };
    let _ = writeln!(
        out,
        "- **Shards:** {shards_label} | **Wall time:** {} | **Total compute:** {}\n",
        format_duration(merged.wall_duration_ms),
        format_duration(merged.total_duration_ms)
    );

    let _ = writeln!(
        out,
        "| Metric | Passed | Failed | Timeout | Skip | Total | Pass Rate |"
    );
    let _ = writeln!(out, "| --- | ---: | ---: | ---: | ---: | ---: | ---: |");
    write_summary_row(&mut out, primary_label, &merged.summary);
    if let Some(subtests) = &merged.subtests {
        write_summary_row(&mut out, "Subtests", subtests);
    }

    if !merged.groups.is_empty() {
        let _ = writeln!(out, "\n### {group_heading}\n");
        let mut sorted_groups: Vec<(&String, &GroupReport)> = merged.groups.iter().collect();
        sorted_groups.sort_by_key(|(name, group)| {
            let sub_passed = group.subtests.as_ref().map_or(0, |s| s.passed);
            (
                Reverse(group.summary.passed),
                Reverse(sub_passed),
                name.as_str(),
            )
        });

        let has_subtests = merged.subtests.is_some();
        if has_subtests {
            let _ = writeln!(
                out,
                "| {group_col} | {primary_label} Pass | {primary_label} Total | Pass Rate | Subtests Pass | Subtests Total | Subtest Rate |"
            );
            let _ = writeln!(out, "| --- | ---: | ---: | ---: | ---: | ---: | ---: |");
            for (name, group) in sorted_groups {
                let f_total = group.summary.total();
                let sub = group.subtests.as_ref();
                let s_passed = sub.map_or(0, |s| s.passed);
                let s_total = sub.map_or(0, CountSummary::total);
                let _ = writeln!(
                    out,
                    "| `{name}` | {} | {} | {} | {} | {} | {} |",
                    group.summary.passed,
                    f_total,
                    format_rate(group.summary.passed, f_total),
                    s_passed,
                    s_total,
                    format_rate(s_passed, s_total)
                );
            }
        } else {
            let _ = writeln!(
                out,
                "| {group_col} | Passed | Failed | Timeout | Skip | Total | Pass Rate |"
            );
            let _ = writeln!(out, "| --- | ---: | ---: | ---: | ---: | ---: | ---: |");
            for (name, group) in sorted_groups {
                let escaped = format!("`{name}`");
                write_summary_row(&mut out, &escaped, &group.summary);
            }
        }
    }

    if merged.shards.len() > 1 {
        let _ = writeln!(out, "\n<details>");
        let _ = writeln!(
            out,
            "<summary>Shard timings ({} shards)</summary>\n",
            merged.shards.len()
        );
        let _ = writeln!(
            out,
            "| Shard | Jobs | Passed / Total | Timeout | Duration |"
        );
        let _ = writeln!(out, "| --- | ---: | ---: | ---: | ---: |");
        for timing in &merged.shards {
            let shard_str = timing
                .shard
                .map(|s| s.to_string())
                .unwrap_or_else(|| "-".to_string());
            let _ = writeln!(
                out,
                "| {shard_str} | {} | {} / {} | {} | {} |",
                timing.jobs,
                timing.passed,
                timing.total,
                timing.timed_out,
                format_duration(timing.duration_ms)
            );
        }
        let _ = writeln!(out, "\n</details>");
    }

    out
}

fn write_summary_row(out: &mut String, label: &str, counts: &CountSummary) {
    let total = counts.total();
    let _ = writeln!(
        out,
        "| {label} | {} | {} | {} | {} | {total} | {} |",
        counts.passed,
        counts.failed,
        counts.timed_out,
        counts.skipped,
        format_rate(counts.passed, total)
    );
}

fn format_rate(passed: usize, total: usize) -> String {
    if total == 0 {
        "-".to_string()
    } else {
        format!("{:.1}%", (passed as f64 / total as f64) * 100.0)
    }
}

fn format_duration(duration_ms: u64) -> String {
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
        let mut groups = BTreeMap::new();
        groups.insert(
            "dom".to_string(),
            GroupReport {
                summary: count(dom_pass, dom_fail, 0, 0),
                subtests: Some(count(dom_pass * 2, dom_fail * 2, 0, 0)),
            },
        );
        groups.insert(
            "xhr".to_string(),
            GroupReport {
                summary: count(xhr_pass, xhr_fail, 1, 0),
                subtests: Some(count(xhr_pass * 3, xhr_fail * 2, 0, 0)),
            },
        );
        let files_summary = count(dom_pass + xhr_pass, dom_fail + xhr_fail, 1, 0);
        let sub_summary = count(
            dom_pass * 2 + xhr_pass * 3,
            dom_fail * 2 + xhr_fail * 2,
            0,
            0,
        );
        SuiteReport {
            suite: "wpt".to_string(),
            shard: Some(ShardSpec { index, total }),
            jobs: 4,
            duration_ms,
            summary: files_summary,
            subtests: Some(sub_summary),
            groups,
        }
    }

    #[test]
    fn merge_reports_combines_wpt_shards_and_sorts_timings() {
        let r2 = wpt_shard_report(2, 2, 12_500, 3, 2, 4, 1);
        let r1 = wpt_shard_report(1, 2, 18_200, 5, 1, 2, 3);

        let merged = merge_reports(&[r2, r1]).unwrap();
        assert_eq!(merged.suite, "wpt");
        assert_eq!(merged.shards_received, 2);
        assert_eq!(merged.shards_expected, Some(2));
        assert!(merged.missing_shards.is_empty());
        assert_eq!(merged.wall_duration_ms, 18_200);
        assert_eq!(merged.total_duration_ms, 30_700);
        assert_eq!(merged.summary, count(14, 7, 2, 0));
        assert_eq!(merged.subtests, Some(count(34, 14, 0, 0)));
        assert_eq!(merged.groups["dom"].summary, count(8, 3, 0, 0));
        assert_eq!(merged.groups["xhr"].summary, count(6, 4, 2, 0));
        assert_eq!(
            merged
                .shards
                .iter()
                .map(|s| s.shard.unwrap().index)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
    }

    #[test]
    fn merge_reports_detects_missing_shards() {
        let r1 = wpt_shard_report(1, 4, 5_000, 1, 1, 1, 0);
        let r3 = wpt_shard_report(3, 4, 6_000, 2, 0, 0, 1);

        let merged = merge_reports(&[r1, r3]).unwrap();
        assert_eq!(merged.shards_received, 2);
        assert_eq!(merged.shards_expected, Some(4));
        assert_eq!(merged.missing_shards, vec![2, 4]);

        let md = render_markdown(&merged);
        assert!(md.contains("> [!WARNING]"));
        assert!(md.contains("Missing shard report(s): 2, 4 (received 2/4 shards)."));
        assert!(md.contains("## WPT Summary"));
        assert!(md.contains("| Files |"));
        assert!(md.contains("| Subtests |"));
        assert!(md.contains("### By Area"));
        assert!(md.contains("<summary>Shard timings (2 shards)</summary>"));
    }

    #[test]
    fn merge_reports_rejects_invalid_combinations() {
        assert!(merge_reports(&[]).is_err());

        let wpt = wpt_shard_report(1, 2, 1000, 1, 0, 0, 0);
        let pw = SuiteReport {
            suite: "pw".to_string(),
            shard: Some(ShardSpec { index: 2, total: 2 }),
            jobs: 2,
            duration_ms: 500,
            summary: count(1, 0, 0, 0),
            subtests: None,
            groups: BTreeMap::new(),
        };
        assert!(merge_reports(&[wpt.clone(), pw]).is_err());

        let wrong_total = wpt_shard_report(2, 4, 1000, 1, 0, 0, 0);
        assert!(merge_reports(&[wpt.clone(), wrong_total]).is_err());

        let duplicate = wpt_shard_report(1, 2, 1000, 1, 0, 0, 0);
        assert!(merge_reports(&[wpt, duplicate]).is_err());
    }

    #[test]
    fn render_markdown_handles_minimal_pw_report_without_subtests_or_groups() {
        let pw = SuiteReport {
            suite: "pw".to_string(),
            shard: None,
            jobs: 4,
            duration_ms: 65_200,
            summary: count(97, 35, 2, 2),
            subtests: None,
            groups: BTreeMap::new(),
        };
        let merged = merge_reports(&[pw]).unwrap();
        let md = render_markdown(&merged);

        assert!(md.contains("## PW Summary"));
        assert!(md.contains("**Wall time:** 1m 05.2s"));
        assert!(md.contains("| Tests | 97 | 35 | 2 | 2 | 136 | 71.3% |"));
        assert!(!md.contains("| Subtests |"));
        assert!(!md.contains("### By "));
        assert!(!md.contains("Shard timings"));
        assert!(!md.contains("[!WARNING]"));
    }
}
