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
    let outcomes = pool::run_parallel(
        selected,
        jobs,
        || WptWorker::new(Arc::clone(&resource_cache)),
        |worker, path| {
            if server_down.load(Ordering::Relaxed) {
                return FileOutcome::Error("skipped: wpt serve is down".to_string());
            }
            worker.run_test(base_url, path, per_test_timeout)
        },
    )?;

    Ok(selected.iter().cloned().zip(outcomes).collect())
}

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
