#![forbid(unsafe_code)]

mod cli;
mod config;
mod infra;
mod report;
mod selection;
mod suites;

use std::process::ExitCode;

use clap::Parser;

use crate::cli::{Cli, Command};
use crate::config::SuiteConfig;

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
    match cli.command {
        Command::Pw(args) => {
            let cfg = SuiteConfig::load()?;
            suites::pw::run(&cfg, args).await
        }
        Command::Wpt(args) => {
            let cfg = SuiteConfig::load()?;
            suites::wpt::run(&cfg, args).await
        }
        Command::Vitest { url } => suites::vitest::run(url).await,
        Command::Summarize(args) => report::summarize::run(args),
    }
}
