use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use crate::actions::specs::ShardSpec;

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
}

#[derive(Debug, Args)]
pub struct PwArgs {
    /// Allow-listed spec filenames to run (e.g. page-basic.spec.ts).
    pub specs: Vec<String>,

    /// Run a specific allow-listed spec (can be repeated).
    #[arg(short = 's', long = "spec", value_name = "FILE")]
    pub spec: Vec<String>,

    /// Filter allow-listed specs by filename substring.
    #[arg(short = 'f', long = "filter", value_name = "SUBSTR")]
    pub filter: Option<String>,

    /// Pass `--grep <REGEX>` to the Playwright test runner.
    #[arg(short = 'g', long = "grep", value_name = "REGEX")]
    pub grep: Option<String>,

    /// Worker count (`0` or omitted = auto max logical CPUs).
    #[arg(short = 'j', long = "jobs", value_name = "COUNT")]
    pub jobs: Option<usize>,

    /// Run only a deterministic 1-indexed shard (e.g. 1/8).
    #[arg(long = "shard", value_name = "INDEX/TOTAL")]
    pub shard: Option<ShardSpec>,

    /// Write a machine-readable JSON summary report to this path.
    #[arg(long = "json-out", value_name = "PATH")]
    pub json_out: Option<PathBuf>,

    /// Ensure the Playwright cache is set up and exit without running tests.
    #[arg(long)]
    pub setup_only: bool,

    /// Rebuild the Playwright cache even if the stamp matches.
    #[arg(long)]
    pub force_setup: bool,
}

#[derive(Debug, Args)]
pub struct WptArgs {
    /// Explicit WPT test paths to run (e.g. /dom/nodes/CharacterData-data.html).
    pub tests: Vec<String>,

    /// Filter allow-listed WPT paths by substring (e.g. /dom/nodes/).
    #[arg(short = 'f', long = "filter", value_name = "SUBSTR")]
    pub filter: Option<String>,

    /// Cap the number of WPT files executed in a single run (applied after `--shard`).
    #[arg(short = 'n', long = "limit", value_name = "COUNT")]
    pub limit: Option<usize>,

    /// Worker thread count (`0` or omitted = auto max logical CPUs).
    #[arg(short = 'j', long = "jobs", value_name = "COUNT")]
    pub jobs: Option<usize>,

    /// Run only a deterministic 1-indexed shard (e.g. 1/8).
    #[arg(long = "shard", value_name = "INDEX/TOTAL")]
    pub shard: Option<ShardSpec>,

    /// Write a machine-readable JSON summary report to this path.
    #[arg(long = "json-out", value_name = "PATH")]
    pub json_out: Option<PathBuf>,

    /// Per-test timeout in milliseconds.
    #[arg(long = "timeout-ms", default_value_t = 5_000, value_name = "MS")]
    pub timeout_ms: u64,

    /// Ensure the WPT checkout is synced to the pinned revision and exit.
    #[arg(long)]
    pub setup_only: bool,

    /// Re-clone the WPT cache even if HEAD matches the pinned revision.
    #[arg(long)]
    pub force_setup: bool,

    /// Print per-test outcome lines even for passing tests.
    #[arg(short = 'v', long = "verbose")]
    pub verbose: bool,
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
