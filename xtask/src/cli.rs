use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "xtask",
    version,
    about = "Snowkite upstream tracking and maintenance CLI",
    propagate_version = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Resolve upstream.toml and write (or check) upstream.lock.
    Lock(LockArgs),

    /// Materialise vendor/kitesurf-core, vendor/crates/*, and tests/upstream/ from upstream.lock.
    Sync(SyncArgs),

    /// Manage Snowkite's patch series against kitesurf-core.
    Patch(PatchArgs),

    /// Show pinned upstream tag, lockfile state, and local vendor status.
    Status,
}

#[derive(Debug, Args)]
pub struct LockArgs {
    /// Verify upstream.lock is up to date without modifying it.
    #[arg(long)]
    pub check: bool,
}

#[derive(Debug, Args)]
pub struct SyncArgs {
    /// Assert that upstream.lock exists and matches upstream.toml (do not update the lockfile).
    #[arg(long, conflicts_with = "frozen")]
    pub locked: bool,

    /// Sync strictly from upstream.lock without checking upstream.toml.
    #[arg(long, conflicts_with = "locked")]
    pub frozen: bool,

    /// Skip syncing upstream Playwright test expectations.
    #[arg(long)]
    pub skip_tests: bool,
}

#[derive(Debug, Args)]
pub struct PatchArgs {
    #[command(subcommand)]
    pub command: PatchCommand,
}

#[derive(Debug, Subcommand)]
pub enum PatchCommand {
    /// Export commits from vendor/kitesurf-core (upstream-base..HEAD) to patches/kitesurf-core/.
    Export,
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
