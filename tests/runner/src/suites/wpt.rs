//! `cargo suite wpt` — in-process Web Platform Tests (WPT) runner using `snowkite-runtime`.

mod executor;
mod harness;
mod server;
mod setup;
mod transport;

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::cli::WptArgs;
use crate::config::SuiteConfig;
use crate::infra::output::JsonFile;
use crate::report::{CountSummary, GroupBreakdown, ShardRun, SuiteKind, SuiteReport};
use crate::selection::{self, ShardSpec};

use self::harness::FileOutcome;
use self::server::WptServer;

/// Exit status for a run that could not measure the browser, such as one whose
/// `wpt serve` died. Test failures exit with 1.
const INFRA_FAILURE: u8 = 2;

pub async fn run(cfg: &SuiteConfig, args: WptArgs) -> Result<ExitCode, String> {
    let wpt_dir = cfg.cache_dir("wpt", Some("SNOWKITE_WPT_DIR"));
    let vendor_wpt = cfg.vendor_suite_dir("wpt");
    let revision = setup::load_revision(&vendor_wpt.join("wpt-revision.json"))?;

    let skipped = setup::ensure_setup(
        cfg.repo_root(),
        cfg.wpt(),
        &wpt_dir,
        &revision,
        args.common.force_setup,
    )?;

    if args.common.setup_only {
        let state = if skipped { "up to date" } else { "complete" };
        println!(
            "[wpt] setup {state} ({} @ {})",
            wpt_dir.display(),
            &revision[..12]
        );
        return Ok(ExitCode::SUCCESS);
    }

    let allow_list = selection::load_allow_list(&vendor_wpt.join("wpt-tests.json"))?;
    let mut selected =
        selection::select_items(&allow_list, args.common.filter.as_deref(), &args.tests);
    if let Some(shard) = args.common.shard {
        selected = selection::apply_shard(&selected, shard);
    }
    if let Some(limit) = args.limit {
        selected.truncate(limit);
    }
    if selected.is_empty() {
        return Err("no allow-listed WPT tests matched selection".to_string());
    }

    let jobs = selection::resolve_jobs(args.common.jobs)
        .min(selected.len())
        .max(1);
    let work_dir = cfg.results_dir("wpt");
    let mut server = WptServer::start(&wpt_dir, &work_dir).await?;
    let shard_note = args
        .common
        .shard
        .map(|s| format!(" [shard {s}]"))
        .unwrap_or_default();
    println!(
        "[wpt] running {} test(s) with {jobs} worker(s){shard_note} against {}{}",
        selected.len(),
        server.base_url(),
        if server.is_external() {
            " (external)"
        } else {
            ""
        }
    );

    let per_test_timeout = Duration::from_millis(args.timeout_ms);
    let started = Instant::now();
    let base_url = server.base_url().to_string();
    let selected_owned = selected;
    let server_down = Arc::new(AtomicBool::new(false));

    // Run V8 isolates on dedicated OS worker threads (`JsRuntime` is `!Send` and
    // `SnapshotGate` allows true multi-thread parallelism for `SnapshotKey::DomShim`).
    let worker_server_down = Arc::clone(&server_down);
    let mut workers = tokio::task::spawn_blocking(move || {
        executor::execute_parallel(
            &selected_owned,
            &base_url,
            jobs,
            per_test_timeout,
            &worker_server_down,
        )
    });

    // Watch the server while the tests run. Once it is gone every later test would
    // fail on a refused connection, so stop the workers and report the run as an
    // infrastructure failure rather than as test results.
    let server_exit = tokio::select! {
        joined = &mut workers => {
            let outcomes = joined.map_err(|e| format!("WPT worker pool panicked: {e}"))??;
            Ok(outcomes)
        }
        reason = server.exited() => Err(reason),
    };
    let outcomes = match server_exit {
        Ok(outcomes) => outcomes,
        Err(reason) => {
            server_down.store(true, Ordering::Relaxed);
            let _ = workers.await;
            let elapsed = started.elapsed().as_secs_f64();
            eprintln!(
                "[wpt] infrastructure failure{shard_note}: {}",
                server.failure_message(&format!("{reason} after {elapsed:.2}s of testing"))
            );
            server.stop().await;
            return Ok(ExitCode::from(INFRA_FAILURE));
        }
    };

    let duration_ms = started.elapsed().as_millis() as u64;
    server.stop().await;

    let report = aggregate_outcomes(
        &outcomes,
        args.common.shard,
        jobs,
        duration_ms,
        args.timeout_ms,
        args.verbose,
    );

    println!(
        "\n[wpt] files:    {} ({:.2}s)",
        report.run.summary,
        duration_ms as f64 / 1000.0
    );
    if let Some(sub) = &report.subtests {
        println!(
            "[wpt] subtests: PASS={} FAIL={} (total {})",
            sub.passed,
            sub.failed,
            sub.total()
        );
    }

    if let Some(out_path) = args.common.json_out {
        JsonFile::new(out_path).write(&report)?;
    }

    Ok(
        if report.run.summary.failed == 0 && report.run.summary.timed_out == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        },
    )
}

fn area_of_path(test_path: &str) -> String {
    test_path
        .trim_start_matches('/')
        .split('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("root")
        .to_string()
}

fn aggregate_outcomes(
    outcomes: &[(String, FileOutcome)],
    shard: Option<ShardSpec>,
    jobs: usize,
    duration_ms: u64,
    timeout_ms: u64,
    verbose: bool,
) -> SuiteReport {
    let mut summary = CountSummary::default();
    let mut subtests = CountSummary::default();
    let mut groups = GroupBreakdown::default();

    for (test_path, outcome) in outcomes {
        let group = groups.entry(area_of_path(test_path));
        let group_sub = group.subtests.get_or_insert_with(CountSummary::default);

        match outcome {
            FileOutcome::Pass {
                sub_passed,
                sub_total,
            } => {
                summary.passed += 1;
                group.summary.passed += 1;
                subtests.passed += sub_passed;
                group_sub.passed += sub_passed;
                if verbose {
                    println!("PASS  {test_path} ({sub_passed}/{sub_total})");
                }
            }
            FileOutcome::Fail {
                sub_passed,
                sub_total,
                detail,
            } => {
                summary.failed += 1;
                group.summary.failed += 1;
                let sub_failed = sub_total.saturating_sub(*sub_passed);
                subtests.passed += sub_passed;
                subtests.failed += sub_failed;
                group_sub.passed += sub_passed;
                group_sub.failed += sub_failed;
                println!("FAIL  {test_path} ({sub_passed}/{sub_total}) {detail}");
            }
            FileOutcome::Timeout => {
                summary.timed_out += 1;
                group.summary.timed_out += 1;
                println!("TIME  {test_path} (>{timeout_ms}ms)");
            }
            FileOutcome::Error(msg) => {
                summary.failed += 1;
                group.summary.failed += 1;
                println!("ERR   {test_path} -> {msg}");
            }
        }
    }

    SuiteReport {
        suite: SuiteKind::Wpt,
        run: ShardRun {
            shard,
            jobs,
            duration_ms,
            summary,
        },
        subtests: Some(subtests),
        groups,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggregate_outcomes_computes_overall_and_per_area_totals() {
        let outcomes = vec![
            (
                "/dom/nodes/a.html".to_string(),
                FileOutcome::Pass {
                    sub_passed: 3,
                    sub_total: 3,
                },
            ),
            (
                "/dom/events/b.html".to_string(),
                FileOutcome::Fail {
                    sub_passed: 1,
                    sub_total: 4,
                    detail: "boom".to_string(),
                },
            ),
            ("/xhr/c.html".to_string(), FileOutcome::Timeout),
        ];
        let shard = Some(ShardSpec { index: 1, total: 8 });
        let report = aggregate_outcomes(&outcomes, shard, 4, 1234, 5000, false);

        assert_eq!(report.run.summary.passed, 1);
        assert_eq!(report.run.summary.failed, 1);
        assert_eq!(report.run.summary.timed_out, 1);
        assert_eq!(report.run.summary.total(), 3);

        let sub = report.subtests.as_ref().unwrap();
        assert_eq!(sub.passed, 4);
        assert_eq!(sub.failed, 3);
        assert_eq!(sub.total(), 7);

        assert_eq!(report.groups.get("dom").unwrap().summary.passed, 1);
        assert_eq!(report.groups.get("dom").unwrap().summary.failed, 1);
        assert_eq!(report.groups.get("xhr").unwrap().summary.timed_out, 1);
    }
}
