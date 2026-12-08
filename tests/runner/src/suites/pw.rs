//! `cargo suite pw` — upstream Playwright page test suite runner.

mod parser;
mod setup;

use std::fs;
use std::process::ExitCode;
use std::time::Instant;

use crate::cli::PwArgs;
use crate::config::SuiteConfig;
use crate::infra::cdp_server::RunningCdpServer;
use crate::infra::output::JsonFile;
use crate::infra::{fs as xfs, node};
use crate::report::{GroupBreakdown, ShardRun, SuiteKind, SuiteReport};
use crate::selection;

pub async fn run(cfg: &SuiteConfig, args: PwArgs) -> Result<ExitCode, String> {
    let pw_dir = cfg.cache_dir("playwright", Some("SNOWKITE_PW_DIR"));
    let vendor_pw = cfg.vendor_suite_dir("pw");
    let skipped = setup::ensure_setup(
        cfg.repo_root(),
        cfg.pw(),
        &pw_dir,
        &vendor_pw.join("patches"),
        args.common.force_setup,
    )?;

    if args.common.setup_only {
        let state = if skipped { "up to date" } else { "complete" };
        println!("[pw] setup {state} ({})", pw_dir.display());
        return Ok(ExitCode::SUCCESS);
    }

    let allow_list = selection::load_allow_list(&vendor_pw.join("pw-tests.json"))?;
    let requested: Vec<String> = args.spec.into_iter().chain(args.specs).collect();
    let mut selected =
        selection::select_items(&allow_list, args.common.filter.as_deref(), &requested);
    if let Some(shard) = args.common.shard {
        selected = selection::apply_shard(&selected, shard);
    }
    if selected.is_empty() {
        return Err("no allow-listed Playwright specs matched selection".to_string());
    }

    let jobs = selection::resolve_jobs(args.common.jobs);
    let out_dir = cfg.results_dir("pw");
    xfs::ensure_dir(&out_dir)?;
    let raw_report_path = out_dir.join("report.json");
    let _ = fs::remove_file(&raw_report_path);

    let server = RunningCdpServer::start().await?;
    let shard_note = args
        .common
        .shard
        .map(|s| format!(" [shard {s}]"))
        .unwrap_or_default();
    println!(
        "[pw] running {} spec(s) with {jobs} worker(s){shard_note} against {}{}",
        selected.len(),
        server.ws_endpoint(),
        if server.is_external() {
            " (external)"
        } else {
            ""
        }
    );

    let mut node_args = vec![
        "packages/playwright/cli.js".to_string(),
        "test".to_string(),
        "--config=tests/kitesurf/playwright.config.ts".to_string(),
        format!("--workers={jobs}"),
    ];
    node_args.extend(selected);
    if let Some(grep) = args.grep {
        node_args.push("--grep".to_string());
        node_args.push(grep);
    }

    let started = Instant::now();
    let raw_report_str = raw_report_path.to_string_lossy().into_owned();
    let status = node::run_node(
        &pw_dir,
        &node_args,
        &[
            ("PWPAGE_IMPL", "kitesurf"),
            ("KITESURF_WS", server.ws_endpoint()),
            ("PWTEST_JSON_OUTPUT", &raw_report_str),
        ],
    )
    .await?;
    let duration_ms = started.elapsed().as_millis() as u64;
    server.stop().await;

    if raw_report_path.exists() {
        let raw = fs::read_to_string(&raw_report_path)
            .map_err(|e| format!("failed to read {}: {e}", raw_report_path.display()))?;
        let summary = parser::summarize_report(&raw)?;
        println!(
            "\n[pw] summary: {summary} ({:.2}s)",
            duration_ms as f64 / 1000.0
        );
        if let Some(out_path) = args.common.json_out {
            let report = SuiteReport {
                suite: SuiteKind::Pw,
                run: ShardRun {
                    shard: args.common.shard,
                    jobs,
                    duration_ms,
                    summary,
                },
                subtests: None,
                groups: GroupBreakdown::default(),
            };
            JsonFile::new(out_path).write(&report)?;
        }
    }

    Ok(if status.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
