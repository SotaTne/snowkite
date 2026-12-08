//! In-process WPT worker execution built on `infra::pool::run_parallel`.

use std::time::Duration;

use snowkite_io_std::{ReqwestTransport, TokioClock};
use snowkite_runtime::{run_until_idle, Browser, EventLoopOptions};
use snowkite_state_std::MemoryStateProvider;
use tokio::runtime::{Builder, Runtime};
use tokio::time::timeout;

use crate::infra::pool;

use super::harness::{
    classify_page_result, first_line, FileOutcome, HARNESS_SCRAPE_JS,
    WPT_DISPATCH_AND_MAYBE_SCRAPE_JS, WPT_INIT_HOOK_JS,
};

/// Per-thread WPT execution context owning a `current_thread` Tokio runtime and
/// reusable HTTP client (`!Send` V8 isolates are created and dropped on this thread).
struct WptWorker {
    rt: Runtime,
    transport: ReqwestTransport,
}

impl WptWorker {
    fn new() -> Result<Self, String> {
        let rt = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("tokio worker runtime init failed: {e}"))?;
        let transport =
            ReqwestTransport::new().map_err(|e| format!("HTTP transport init failed: {e}"))?;
        Ok(Self { rt, transport })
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
pub fn execute_parallel(
    selected: &[String],
    base_url: &str,
    jobs: usize,
    per_test_timeout: Duration,
) -> Result<Vec<(String, FileOutcome)>, String> {
    let outcomes = pool::run_parallel(selected, jobs, WptWorker::new, |worker, path| {
        worker.run_test(base_url, path, per_test_timeout)
    })?;

    Ok(selected.iter().cloned().zip(outcomes).collect())
}

async fn run_single_test(
    url: &str,
    transport: ReqwestTransport,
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

    if !sync_result.is_empty() {
        return classify_page_result(&sync_result);
    }

    let options = EventLoopOptions {
        timeout: Some(per_test_timeout),
        ..Default::default()
    };
    match timeout(
        per_test_timeout,
        run_until_idle(&mut browser, &clock, &mut page, options),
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
