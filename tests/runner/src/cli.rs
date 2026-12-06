use clap::{Args, Parser, Subcommand};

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

    /// Ensure the Playwright cache is set up and exit without running tests.
    #[arg(long)]
    pub setup_only: bool,

    /// Rebuild the Playwright cache even if the stamp matches.
    #[arg(long)]
    pub force_setup: bool,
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
