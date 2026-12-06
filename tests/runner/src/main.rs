#![forbid(unsafe_code)]

mod actions;
mod cli;
mod commands;
mod paths;

use std::process::ExitCode;

use clap::Parser;

use crate::cli::{Cli, Command};
use crate::paths::SuitePaths;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match dispatch(cli).await {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn dispatch(cli: Cli) -> Result<ExitCode, String> {
    let paths = SuitePaths::discover()?;
    match cli.command {
        Command::Pw(args) => commands::pw::run(&paths, args).await,
    }
}
