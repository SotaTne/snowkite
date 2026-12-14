//! In-process WPT worker execution built on `infra::pool::run_parallel`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use snowkite_io_std::{ReqwestTransport, TokioClock};
use snowkite_runtime::{run_until, Browser, EventLoopOptions};
use snowkite_state_std::MemoryStateProvider;
use tokio::runtime::{Builder, Runtime};
use tokio::time::timeout;

use crate::infra::pool;

use super::harness::{
    classify_page_result, first_line, FileOutcome, HARNESS_DONE_CHECK_JS, HARNESS_SCRAPE_JS,
    NO_HARNESS_SENTINEL, WPT_DISPATCH_AND_MAYBE_SCRAPE_JS, WPT_INIT_HOOK_JS,
};
use super::transport::{new_resource_cache, CachingWptTransport, WptResourceCache};

/// Per-thread WPT execution context owning a `current_thread` Tokio runtime and
/// reusable caching HTTP transport (`!Send` V8 isolates are created and dropped on this thread).
struct WptWorker {
    rt: Runtime,
    transport: CachingWptTransport<ReqwestTransport>,
}

impl WptWorker {
    fn new(cache: WptResourceCache) -> Result<Self, String> {
        let rt = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("tokio worker runtime init failed: {e}"))?;
        let inner =
            ReqwestTransport::new().map_err(|e| format!("HTTP transport init failed: {e}"))?;
        Ok(Self {
            rt,
            transport: CachingWptTransport::new(inner, cache),
        })
    }

    fn run_test(&mut self, base_url: &str, test_path: &str, timeout_dur: Duration) -> FileOutcome {
        let url = format!("{base_url}{test_path}");
        let transport = self.transport.clone();
        self.rt
            .block_on(run_single_test(&url, transport, timeout_dur))
    }
}

/// Execute `selected` WPT test paths in parallel across `jobs` OS worker threads,
/// returning `(test_path, outcome)` pairs in the original `selected` order.
///
/// Once `server_down` is set, the remaining tests are skipped: they could only fail
/// on a refused connection, and the caller discards the run.
pub fn execute_parallel(
    selected: &[String],
    base_url: &str,
    jobs: usize,
    per_test_timeout: Duration,
    server_down: &AtomicBool,
) -> Result<Vec<(String, FileOutcome)>, String> {
    let resource_cache = new_resource_cache();
    run_guarded(
        selected,
        jobs,
        || WptWorker::new(Arc::clone(&resource_cache)),
        |worker, path| worker.run_test(base_url, path, per_test_timeout),
        server_down,
    )
}

/// [`pool::run_parallel`] over `selected`, skipping every test that a worker picks up
/// after `server_down` is set. A test already past that check still runs, so at most
/// one test per worker starts after the flag.
fn run_guarded<W>(
    selected: &[String],
    jobs: usize,
    init_worker: impl Fn() -> Result<W, String> + Sync,
    run: impl Fn(&mut W, &str) -> FileOutcome + Sync,
    server_down: &AtomicBool,
) -> Result<Vec<(String, FileOutcome)>, String> {
    let outcomes = pool::run_parallel(selected, jobs, init_worker, |worker, path| {
        if server_down.load(Ordering::Relaxed) {
            return FileOutcome::Error(SKIPPED_SERVER_DOWN.to_string());
        }
        run(worker, path)
    })?;
    Ok(selected.iter().cloned().zip(outcomes).collect())
}

const SKIPPED_SERVER_DOWN: &str = "skipped: wpt serve is down";

async fn run_single_test(
    url: &str,
    transport: CachingWptTransport<ReqwestTransport>,
    per_test_timeout: Duration,
) -> FileOutcome {
    let clock = TokioClock::new();
    let mut browser = Browser::new(MemoryStateProvider::new(), transport);

    let mut page = match timeout(
        per_test_timeout,
        browser.goto_with_init_script(url, Some(WPT_INIT_HOOK_JS)),
    )
    .await
    {
        Ok(Ok(page)) => page,
        Ok(Err(e)) => return FileOutcome::Error(first_line(&e.to_string())),
        Err(_) => return FileOutcome::Timeout,
    };

    let sync_result = match page.eval_to_string(WPT_DISPATCH_AND_MAYBE_SCRAPE_JS) {
        Ok(s) => s,
        Err(e) => return FileOutcome::Error(first_line(&e.to_string())),
    };

    if sync_result == NO_HARNESS_SENTINEL {
        return FileOutcome::Error("testharness.js did not initialize".to_string());
    }
    if !sync_result.is_empty() {
        return classify_page_result(&sync_result);
    }

    // Let the outer timeout classify an expired completion wait consistently.
    match timeout(
        per_test_timeout,
        run_until(
            &mut browser,
            &clock,
            &mut page,
            EventLoopOptions::default(),
            |p| Ok(p.eval_to_string(HARNESS_DONE_CHECK_JS)? == "1"),
        ),
    )
    .await
    {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => return FileOutcome::Error(first_line(&e.to_string())),
        Err(_) => return FileOutcome::Timeout,
    }

    let raw = match page.eval_to_string(HARNESS_SCRAPE_JS) {
        Ok(s) => s,
        Err(e) => return FileOutcome::Error(first_line(&e.to_string())),
    };

    classify_page_result(&raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn paths(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("/t{i}.html")).collect()
    }

    fn ran(path: &str) -> FileOutcome {
        FileOutcome::Error(format!("ran {path}"))
    }

    fn skipped() -> FileOutcome {
        FileOutcome::Error(SKIPPED_SERVER_DOWN.to_string())
    }

    #[test]
    fn a_server_down_before_the_run_skips_every_test() {
        let flag = AtomicBool::new(true);
        let calls = AtomicUsize::new(0);
        let out = run_guarded(
            &paths(5),
            3,
            || Ok(()),
            |_, path| {
                calls.fetch_add(1, Ordering::Relaxed);
                ran(path)
            },
            &flag,
        )
        .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert_eq!(
            out,
            paths(5)
                .into_iter()
                .map(|p| (p, skipped()))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn with_one_worker_every_test_after_the_flag_is_skipped() {
        // The flag goes up while each test in turn runs.
        for down_at in 0..4 {
            let flag = AtomicBool::new(false);
            let selected = paths(4);
            let out = run_guarded(
                &selected,
                1,
                || Ok(()),
                |_, path| {
                    if path == selected[down_at] {
                        flag.store(true, Ordering::Relaxed);
                    }
                    ran(path)
                },
                &flag,
            )
            .unwrap();
            let expected: Vec<_> = selected
                .iter()
                .enumerate()
                .map(|(i, p)| (p.clone(), if i <= down_at { ran(p) } else { skipped() }))
                .collect();
            assert_eq!(out, expected, "flag set during test {down_at}");
        }
    }

    #[test]
    fn with_many_workers_each_test_runs_once_and_late_starts_are_bounded() {
        // The model of fetch / check / run across workers allows a test to start
        // after the flag only if its worker checked before it: one per worker.
        const JOBS: usize = 4;
        for down_at in [0, 1, 17, 99] {
            let flag = AtomicBool::new(false);
            let late_starts = AtomicUsize::new(0);
            let selected = paths(100);
            let out = run_guarded(
                &selected,
                JOBS,
                || Ok(()),
                |_, path| {
                    if flag.load(Ordering::Relaxed) {
                        late_starts.fetch_add(1, Ordering::Relaxed);
                    }
                    if path == selected[down_at] {
                        flag.store(true, Ordering::Relaxed);
                    }
                    std::thread::yield_now();
                    ran(path)
                },
                &flag,
            )
            .unwrap();
            assert_eq!(out.len(), selected.len());
            for ((path, outcome), expected) in out.iter().zip(&selected) {
                assert_eq!(path, expected, "order must be kept");
                assert!(
                    *outcome == ran(path) || *outcome == skipped(),
                    "{path}: {outcome:?}"
                );
            }
            assert_eq!(out[down_at].1, ran(&selected[down_at]));
            assert!(
                late_starts.load(Ordering::Relaxed) < JOBS,
                "down_at {down_at}: {} tests started after the flag",
                late_starts.load(Ordering::Relaxed)
            );
        }
    }
}
