mod actions;
mod cli;
mod commands;
mod config;

use std::process::ExitCode;

use clap::Parser;

use crate::cli::{Cli, Command};

fn main() -> ExitCode {
    let cli = Cli::parse();
    match dispatch(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn dispatch(cli: Cli) -> Result<(), String> {
    let root = config::repo_root()?;
    match cli.command {
        Command::Sync(args) => commands::sync::run(&root, args),
        Command::ExportPatches => commands::export_patches::run(&root),
        Command::Status => commands::status::run(&root),
    }
}
