//! `snowkite-test-runner summarize` CLI handler.

use std::process::ExitCode;

use crate::cli::SummarizeArgs;
use crate::infra::output::{JsonFile, MarkdownFile, ToMarkdown};
use crate::report::merge::MergedSuiteReport;
use crate::report::{format_duration, SuiteReport};

pub fn run(args: SummarizeArgs) -> Result<ExitCode, String> {
    let reports: Vec<SuiteReport> = args
        .inputs
        .iter()
        .map(|path| JsonFile::new(path).read())
        .collect::<Result<_, _>>()?;

    let merged = MergedSuiteReport::merge(&reports)?;

    if let Some(json_path) = args.json_out {
        JsonFile::new(json_path).write(&merged)?;
    }
    if let Some(md_path) = &args.markdown_out {
        MarkdownFile::new(md_path, args.append_markdown).write(&merged)?;
    }

    println!(
        "[summarize] {}: {} ({} shards, wall {})",
        merged.suite,
        merged.summary,
        merged.coverage.label(),
        format_duration(merged.duration.wall_ms),
    );
    if args.markdown_out.is_none() {
        println!("\n{}", merged.to_markdown());
    }

    Ok(ExitCode::SUCCESS)
}
