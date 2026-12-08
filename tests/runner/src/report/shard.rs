//! Single-shard execution metadata (`ShardRun`) and multi-shard collection (`ShardRuns`).

use serde::{Deserialize, Serialize};

use crate::infra::output::{Align, MarkdownTable, ToMarkdown};
use crate::report::{format_duration, CountSummary};
use crate::selection::ShardSpec;

/// Execution record for a single suite run (one shard or an unsharded run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShardRun {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shard: Option<ShardSpec>,
    pub jobs: usize,
    pub duration_ms: u64,
    pub summary: CountSummary,
}

impl ShardRun {
    pub fn meta_markdown(&self) -> String {
        let shard_note = self
            .shard
            .map(|s| format!("**Shard:** {s} | "))
            .unwrap_or_default();
        format!(
            "- {shard_note}**Jobs:** {} | **Duration:** {}",
            self.jobs,
            format_duration(self.duration_ms)
        )
    }
}

/// Sorted list of shard execution records serialized transparently as a JSON array.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ShardRuns(Vec<ShardRun>);

impl ShardRuns {
    pub fn new_sorted(mut runs: Vec<ShardRun>) -> Self {
        runs.sort_by_key(|run| run.shard.map(|s| s.index).unwrap_or(0));
        Self(runs)
    }

    #[cfg(test)]
    pub fn as_slice(&self) -> &[ShardRun] {
        &self.0
    }
}

impl ToMarkdown for ShardRuns {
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
        for run in &self.0 {
            let shard_str = run
                .shard
                .map(|s| s.to_string())
                .unwrap_or_else(|| "-".to_string());
            table.push_row([
                shard_str,
                run.jobs.to_string(),
                format!("{} / {}", run.summary.passed, run.summary.total()),
                run.summary.timed_out.to_string(),
                format_duration(run.duration_ms),
            ]);
        }
        format!(
            "<details>\n<summary>Shard timings ({} shards)</summary>\n\n{}\n\n</details>",
            self.0.len(),
            table.to_markdown()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_run(index: usize, total: usize, passed: usize, duration_ms: u64) -> ShardRun {
        ShardRun {
            shard: Some(ShardSpec { index, total }),
            jobs: 4,
            duration_ms,
            summary: CountSummary {
                passed,
                failed: 1,
                ..Default::default()
            },
        }
    }

    #[test]
    fn shard_runs_sorts_by_index_and_omits_markdown_for_single_run() {
        let single = ShardRuns::new_sorted(vec![sample_run(1, 1, 5, 1_200)]);
        assert_eq!(single.as_slice().len(), 1);
        assert!(single.to_markdown().is_empty());

        let multi =
            ShardRuns::new_sorted(vec![sample_run(2, 2, 3, 2_000), sample_run(1, 2, 7, 1_500)]);
        assert_eq!(
            multi
                .as_slice()
                .iter()
                .map(|r| r.shard.unwrap().index)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        let md = multi.to_markdown();
        assert!(md.contains("<summary>Shard timings (2 shards)</summary>"));
        assert!(md.contains("| 1/2 | 4 | 7 / 8 | 0 | 1.5s |"));
        assert!(md.contains("| 2/2 | 4 | 3 / 4 | 0 | 2.0s |"));
    }
}
