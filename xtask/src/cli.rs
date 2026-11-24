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

    /// Materialise targets declared in upstream.toml using upstream.lock.
    Sync(SyncArgs),

    /// Manage Snowkite's patch series against patched upstream targets.
    Patch(PatchArgs),

    /// Show pinned upstream tag, lockfile state, and local target status.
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

    /// Sync only the specified target name(s) from upstream.toml (can be repeated).
    #[arg(long = "only", value_name = "TARGET")]
    pub only: Vec<String>,
}

#[derive(Debug, Args)]
pub struct PatchArgs {
    #[command(subcommand)]
    pub command: PatchCommand,
}

#[derive(Debug, Subcommand)]
pub enum PatchCommand {
    /// Export commits (upstream-base..HEAD) from patched target(s) to their configured patches dir.
    Export {
        /// Specific target name to export (defaults to all targets with `patches` configured).
        target: Option<String>,
    },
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
