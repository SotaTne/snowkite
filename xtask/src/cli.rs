use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "xtask",
    version,
    about = "Snowkite build, upstream sync, and maintenance tasks",
    propagate_version = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Fetch pinned Kitesurf tag, materialise vendor crates & kitesurf-core, and apply patches.
    Sync(SyncArgs),

    /// Export commits from vendor/kitesurf-core (upstream-base..HEAD) to patches/kitesurf-core/.
    ExportPatches,

    /// Show pinned upstream tag and local sync state.
    Status,
}

#[derive(Debug, Args)]
pub struct SyncArgs {
    /// Skip re-syncing upstream Playwright test expectations.
    #[arg(long)]
    pub skip_tests: bool,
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
