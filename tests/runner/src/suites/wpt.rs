//! `cargo suite wpt` — in-process Web Platform Tests (WPT) runner using `snowkite-runtime`.

mod executor;
mod harness;
mod server;
mod setup;
mod transport;

use std::future::Future;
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
/// `wpt serve` did not start or died. Test failures exit with 1.
const INFRA_FAILURE: u8 = 2;
/// How often the server's health is checked while tests run, so a server that
/// stopped serving ends the run early instead of timing out every remaining test.
const HEALTH_INTERVAL: Duration = Duration::from_secs(10);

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
    let shard_note = args
        .common
        .shard
        .map(|s| format!(" [shard {s}]"))
        .unwrap_or_default();
    let server = match WptServer::start(&wpt_dir, &work_dir).await {
        Ok(server) => server,
        Err(e) => {
            eprintln!("[wpt] infrastructure failure{shard_note}: {e}");
            return Ok(ExitCode::from(INFRA_FAILURE));
        }
    };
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
    let workers = tokio::task::spawn_blocking(move || {
        executor::execute_parallel(
            &selected_owned,
            &base_url,
            jobs,
            per_test_timeout,
            &worker_server_down,
        )
    });

    // Measured when the workers finish, so stopping the server does not count.
    let workers = async move { (workers.await, started.elapsed()) };
    let (outcomes, duration) =
        match supervise(server, workers, &server_down, started, HEALTH_INTERVAL).await {
            RunEnd::Finished((joined, duration)) => (
                joined.map_err(|e| format!("WPT worker pool panicked: {e}"))??,
                duration,
            ),
            RunEnd::ServerDown(message) => {
                eprintln!("[wpt] infrastructure failure{shard_note}: {message}");
                return Ok(ExitCode::from(INFRA_FAILURE));
            }
        };
    let duration_ms = duration.as_millis() as u64;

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

/// The parts of [`WptServer`] that [`supervise`] uses, so tests can drive it.
trait Supervised {
    /// Resolves once the server process exits. Polled anew on every event, so it
    /// must be cancel safe.
    async fn exited(&mut self) -> String;
    /// `Err` once the server stopped serving, even before its process exits.
    async fn health(&mut self) -> Result<(), String>;
    fn failure_message(&self, reason: &str) -> String;
    async fn stop(self);
}

impl Supervised for WptServer {
    async fn exited(&mut self) -> String {
        WptServer::exited(self).await
    }
    async fn health(&mut self) -> Result<(), String> {
        WptServer::health(self).await
    }
    fn failure_message(&self, reason: &str) -> String {
        WptServer::failure_message(self, reason)
    }
    async fn stop(self) {
        WptServer::stop(self).await
    }
}

/// How a run ended.
#[derive(Debug, PartialEq)]
enum RunEnd<T> {
    /// The workers finished while the server was serving: `T` measured the browser.
    Finished(T),
    /// The server died during the run; the message carries the end of its log.
    ServerDown(String),
}

/// Watch `server` while `workers` run, then stop it on every path.
///
/// A server stops serving in one of two ways. Its subservers close, so tests fail on
/// refused connections, and its process exits a moment later; or a subserver
/// freezes, still accepting connections while every test times out, and the process
/// never exits. So the health is checked every `health_every` while the workers run,
/// and once more when they finish, before their results are trusted. When the server
/// is down, `server_down` tells the workers to skip what is left, and they are
/// awaited before the server is stopped. Of several events ready at once, the exit
/// comes first and then the finished workers, whose results the final check vets.
async fn supervise<S: Supervised, T>(
    mut server: S,
    workers: impl Future<Output = T>,
    server_down: &AtomicBool,
    started: Instant,
    health_every: Duration,
) -> RunEnd<T> {
    enum Event<T> {
        Exited(String),
        Finished(T),
        Tick,
    }

    tokio::pin!(workers);
    let mut ticks =
        tokio::time::interval_at(tokio::time::Instant::now() + health_every, health_every);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let reason = loop {
        let event = tokio::select! {
            biased;
            reason = server.exited() => Event::Exited(reason),
            out = &mut workers => Event::Finished(out),
            _ = ticks.tick() => Event::Tick,
        };
        match event {
            Event::Finished(out) => match server.health().await {
                Ok(()) => {
                    server.stop().await;
                    return RunEnd::Finished(out);
                }
                Err(reason) => break reason,
            },
            Event::Exited(reason) => {
                server_down.store(true, Ordering::Relaxed);
                let _ = workers.await;
                break reason;
            }
            Event::Tick => {
                if let Err(reason) = server.health().await {
                    server_down.store(true, Ordering::Relaxed);
                    let _ = workers.await;
                    break reason;
                }
            }
        }
    };
    let elapsed = started.elapsed().as_secs_f64();
    let message = server.failure_message(&format!("{reason} after {elapsed:.2}s of testing"));
    server.stop().await;
    RunEnd::ServerDown(message)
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
    use std::cell::Cell;
    use std::rc::Rc;
    use tokio::sync::oneshot;

    /// A server whose exit and health a test controls.
    struct FakeServer {
        /// Resolves `exited()`; `None` keeps it pending forever.
        exit: Option<oneshot::Receiver<String>>,
        /// Health results in order; the last one repeats.
        health: Vec<Result<(), String>>,
        health_checks: Rc<Cell<usize>>,
        stopped: Rc<Cell<bool>>,
    }

    impl FakeServer {
        fn new(exit: Option<oneshot::Receiver<String>>, health: &[Result<(), &str>]) -> Self {
            Self {
                exit,
                health: health.iter().map(|h| h.map_err(str::to_string)).collect(),
                health_checks: Rc::default(),
                stopped: Rc::default(),
            }
        }
    }

    impl Supervised for FakeServer {
        async fn exited(&mut self) -> String {
            match self.exit.as_mut() {
                Some(rx) => rx.await.unwrap(),
                None => std::future::pending().await,
            }
        }
        async fn health(&mut self) -> Result<(), String> {
            let n = self.health_checks.get();
            self.health_checks.set(n + 1);
            self.health[n.min(self.health.len() - 1)].clone()
        }
        fn failure_message(&self, reason: &str) -> String {
            format!("{reason} [log tail]")
        }
        async fn stop(self) {
            self.stopped.set(true);
        }
    }

    fn exited_now(reason: &str) -> Option<oneshot::Receiver<String>> {
        let (tx, rx) = oneshot::channel();
        tx.send(reason.to_string()).unwrap();
        Some(rx)
    }

    /// Workers that run until `server_down` is set, then report that they drained.
    async fn until_flag(flag: &AtomicBool) -> &'static str {
        while !flag.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        "drained"
    }

    const TICK: Duration = Duration::from_millis(5);

    struct Ran<T> {
        end: RunEnd<T>,
        stopped: bool,
        health_checks: usize,
        flagged: bool,
    }

    async fn run<T>(server: FakeServer, workers: impl Future<Output = T>) -> Ran<T> {
        let stopped = Rc::clone(&server.stopped);
        let health_checks = Rc::clone(&server.health_checks);
        let flag = AtomicBool::new(false);
        let end = supervise(server, workers, &flag, Instant::now(), TICK).await;
        Ran {
            end,
            stopped: stopped.get(),
            health_checks: health_checks.get(),
            flagged: flag.load(Ordering::Relaxed),
        }
    }

    async fn run_until_flag(server: FakeServer) -> Ran<&'static str> {
        let stopped = Rc::clone(&server.stopped);
        let health_checks = Rc::clone(&server.health_checks);
        let flag = AtomicBool::new(false);
        let end = supervise(server, until_flag(&flag), &flag, Instant::now(), TICK).await;
        Ran {
            end,
            stopped: stopped.get(),
            health_checks: health_checks.get(),
            flagged: flag.load(Ordering::Relaxed),
        }
    }

    fn is_down<T>(end: &RunEnd<T>, reason: &str) -> bool {
        matches!(end, RunEnd::ServerDown(m) if m.starts_with(reason) && m.ends_with("[log tail]"))
    }

    // The cases below are the decision classes of a model of the run: the server
    // stays up, closes (ports refuse, the exit follows) or freezes (connections still
    // accepted, no answer, no exit); health ticks come before or after that; the
    // workers end in success or error. Every path must stop the server, results the
    // workers produced after the server went down must never be reported, and a tick
    // that finds the server down must end the run without waiting for the workers.

    const CLOSED: &str = "ws on port 8004 stopped accepting connections";
    const FROZEN: &str = "http on port 8000 did not serve /resources/testharness.js within 5s";

    #[tokio::test]
    async fn workers_finishing_on_a_healthy_server_are_reported() {
        // Up throughout, or down only after the workers finished, with or without
        // healthy ticks during the run.
        for workers_result in [Ok("ok"), Err("pool error")] {
            let ran = run(FakeServer::new(None, &[Ok(())]), async move {
                tokio::time::sleep(TICK * 4).await;
                workers_result
            })
            .await;
            assert_eq!(ran.end, RunEnd::Finished(workers_result));
            assert!(
                ran.stopped,
                "a worker error must not leave subservers running"
            );
            assert!(!ran.flagged);
            assert!(ran.health_checks >= 2, "ticks and the final check");
        }
    }

    #[tokio::test]
    async fn workers_finishing_after_the_server_went_down_are_not_reported() {
        // Closed or frozen before the workers finished, with no tick in between: only
        // the final check can tell.
        for reason in [CLOSED, FROZEN] {
            for workers_result in [Ok(()), Err("pool error")] {
                let ran = run(FakeServer::new(None, &[Err(reason)]), async move {
                    workers_result
                })
                .await;
                assert!(is_down(&ran.end, reason), "{:?}", ran.end);
                assert!(ran.stopped);
                assert_eq!(ran.health_checks, 1);
            }
        }
    }

    #[tokio::test]
    async fn a_tick_that_finds_the_server_down_ends_the_run_early() {
        // Closed or frozen while the workers run: a tick finds it, the workers are
        // told to skip the rest and awaited, and the server is stopped.
        for reason in [CLOSED, FROZEN] {
            let ran = run_until_flag(FakeServer::new(None, &[Ok(()), Err(reason)])).await;
            assert!(is_down(&ran.end, reason), "{:?}", ran.end);
            assert!(ran.flagged, "workers must be told to skip");
            assert!(ran.stopped);
            assert_eq!(
                ran.health_checks, 2,
                "one healthy tick, then the failing one"
            );
        }
    }

    #[tokio::test]
    async fn exit_during_the_run_drains_the_workers_and_stops_the_server() {
        // Closed and the exit seen while the workers still run.
        let ran = run_until_flag(FakeServer::new(
            exited_now("`python3 wpt serve` exited (exit status: 1)"),
            &[Ok(())],
        ))
        .await;
        assert!(
            is_down(&ran.end, "`python3 wpt serve` exited"),
            "{:?}",
            ran.end
        );
        assert!(ran.flagged, "workers must be told to skip");
        assert!(ran.stopped);
    }

    #[tokio::test]
    async fn exit_and_finished_workers_seen_together_count_as_server_down() {
        // The exit and the finished workers ready at the same poll.
        for workers_result in [Ok(()), Err("pool error")] {
            let ran = run(
                FakeServer::new(exited_now("exited"), &[Ok(())]),
                async move { workers_result },
            )
            .await;
            assert!(is_down(&ran.end, "exited"), "{:?}", ran.end);
            assert!(ran.stopped);
        }
    }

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
