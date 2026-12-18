use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use crate::selection::ShardSpec;

#[derive(Debug, Parser)]
#[command(
    name = "snowkite-test-runner",
    version,
    about = "Run upstream web test suites against Snowkite",
    propagate_version = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run upstream Playwright page specs against an in-process Snowkite CDP server.
    Pw(PwArgs),

    /// Run upstream Web Platform Tests (WPT) in-process against Snowkite's runtime.
    Wpt(WptArgs),

    /// Execute a bundled test file from stdin in a fresh Snowkite page.
    Vitest {
        /// URL assigned to the empty page without fetching it.
        #[arg(long, default_value = "https://snowkite.test/")]
        url: url::Url,
    },

    /// Merge sharded JSON reports and render a Markdown/JSON summary.
    Summarize(SummarizeArgs),
}

/// Shared execution, sharding, reporting, and cache-setup flags flattened into every suite.
#[derive(Debug, Args)]
pub struct CommonRunArgs {
    /// Filter allow-listed entries by substring.
    #[arg(short = 'f', long = "filter", value_name = "SUBSTR")]
    pub filter: Option<String>,

    /// Worker count (`0` or omitted = auto max logical CPUs).
    #[arg(short = 'j', long = "jobs", value_name = "COUNT")]
    pub jobs: Option<usize>,

    /// Run only a deterministic 1-indexed shard (e.g. 1/8).
    #[arg(long = "shard", value_name = "INDEX/TOTAL")]
    pub shard: Option<ShardSpec>,

    /// Write a machine-readable JSON summary report to this path.
    #[arg(long = "json-out", value_name = "PATH")]
    pub json_out: Option<PathBuf>,

    /// Ensure the upstream suite cache is set up and exit without running tests.
    #[arg(long)]
    pub setup_only: bool,

    /// Rebuild the upstream suite cache even if it is already up to date.
    #[arg(long)]
    pub force_setup: bool,
}

#[derive(Debug, Args)]
pub struct PwArgs {
    /// Allow-listed spec filenames to run (e.g. page-basic.spec.ts).
    pub specs: Vec<String>,

    /// Run a specific allow-listed spec (can be repeated).
    #[arg(short = 's', long = "spec", value_name = "FILE")]
    pub spec: Vec<String>,

    /// Pass `--grep <REGEX>` to the Playwright test runner.
    #[arg(short = 'g', long = "grep", value_name = "REGEX")]
    pub grep: Option<String>,

    #[command(flatten)]
    pub common: CommonRunArgs,
}

#[derive(Debug, Args)]
pub struct WptArgs {
    /// Explicit WPT test paths to run (e.g. /dom/nodes/CharacterData-data.html).
    pub tests: Vec<String>,

    /// Cap the number of WPT files executed in a single run (applied after `--shard`).
    #[arg(short = 'n', long = "limit", value_name = "COUNT")]
    pub limit: Option<usize>,

    /// Per-test timeout in milliseconds.
    #[arg(long = "timeout-ms", default_value_t = 5_000, value_name = "MS")]
    pub timeout_ms: u64,

    /// Print per-test outcome lines even for passing tests.
    #[arg(short = 'v', long = "verbose")]
    pub verbose: bool,

    #[command(flatten)]
    pub common: CommonRunArgs,
}

#[derive(Debug, Args)]
pub struct SummarizeArgs {
    /// Per-shard JSON report files produced by `--json-out`.
    #[arg(required = true, value_name = "REPORT_JSON")]
    pub inputs: Vec<PathBuf>,

    /// Write the merged JSON report to this path.
    #[arg(long = "json-out", value_name = "PATH")]
    pub json_out: Option<PathBuf>,

    /// Write a GitHub-flavored Markdown summary table to this path.
    #[arg(long = "markdown-out", value_name = "PATH")]
    pub markdown_out: Option<PathBuf>,

    /// Append to `--markdown-out` (e.g. `$GITHUB_STEP_SUMMARY`) instead of overwriting.
    #[arg(long = "append-markdown")]
    pub append_markdown: bool,
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::Cli;

    #[test]
    fn verify_cli() {
        Cli::command().debug_assert();
    }
}
