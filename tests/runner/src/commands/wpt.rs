//! `cargo suite wpt` — in-process Web Platform Tests (WPT) runner using `snowkite-runtime`.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use snowkite_io_std::{ReqwestTransport, TokioClock};
use snowkite_runtime::{run_until_idle, Browser, EventLoopOptions};
use snowkite_state_std::MemoryStateProvider;
use tokio::time::timeout;

use crate::actions::report::ReportSummary;
use crate::actions::wpt_server::WptServer;
use crate::actions::{fs as xfs, git, specs};
use crate::cli::WptArgs;
use crate::config::{SuiteConfig, WptSuiteConfig};

const WPT_INIT_HOOK_JS: &str = r#"(() => {
  globalThis.__snowkite_wpt_result = null;
  globalThis.__snowkite_wpt_hooked = false;
  globalThis.__snowkite_wpt_on_complete = (tests, harness) => {
    globalThis.__snowkite_wpt_result = {
      has_harness: true,
      harness_status: harness && typeof harness.status === "number" ? harness.status : -1,
      harness_message: harness && harness.message != null ? String(harness.message) : null,
      subtests: (tests || []).map((sub) => ({
        name: String(sub.name ?? ""),
        status: typeof sub.status === "number" ? sub.status : -1,
        message: sub.message != null ? String(sub.message) : null,
      })),
    };
  };
  globalThis.__snowkite_wpt_attach = () => {
    if (globalThis.__snowkite_wpt_hooked) return true;
    const acc = globalThis.add_completion_callback;
    if (typeof acc !== "function") return false;
    try {
      acc(globalThis.__snowkite_wpt_on_complete);
      globalThis.__snowkite_wpt_hooked = true;
      return true;
    } catch {
      return false;
    }
  };
})()"#;

/// Dispatches `DOMContentLoaded` and `load`, then immediately returns the serialized
/// result JSON if `testharness.js` already completed synchronously (avoiding two extra
/// V8 round-trips on synchronous tests). Returns an empty string when async work remains.
const WPT_DISPATCH_AND_MAYBE_SCRAPE_JS: &str = r#"(() => {
  globalThis.__snowkite_wpt_attach?.();
  try {
    if (typeof document !== "undefined" && typeof Event === "function") {
      document.dispatchEvent(new Event("DOMContentLoaded", { bubbles: true }));
    }
  } catch {}
  try {
    if (typeof window !== "undefined" && typeof Event === "function") {
      window.dispatchEvent(new Event("load"));
    }
  } catch {}
  if (globalThis.__snowkite_wpt_result) {
    return JSON.stringify(globalThis.__snowkite_wpt_result);
  }
  return "";
})()"#;

const HARNESS_SCRAPE_JS: &str = r#"(() => {
  if (globalThis.__snowkite_wpt_result) {
    return JSON.stringify(globalThis.__snowkite_wpt_result);
  }
  return JSON.stringify({
    has_harness: false,
    harness_status: -1,
    harness_message: null,
    subtests: [],
  });
})()"#;

#[derive(Debug, Deserialize)]
struct WptRevision {
    revision: String,
}

#[derive(Debug, Deserialize)]
struct WptPageResult {
    has_harness: bool,
    harness_status: i32,
    harness_message: Option<String>,
    subtests: Vec<WptSubtest>,
}

#[derive(Debug, Deserialize)]
struct WptSubtest {
    name: String,
    status: i32,
    message: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum FileOutcome {
    Pass {
        sub_passed: usize,
        sub_total: usize,
    },
    Fail {
        sub_passed: usize,
        sub_total: usize,
        detail: String,
    },
    Timeout,
    Error(String),
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
struct WptFileCounts {
    passed: usize,
    failed: usize,
    timed_out: usize,
    total: usize,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
struct WptSubtestCounts {
    passed: usize,
    failed: usize,
    total: usize,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
struct WptAreaSummary {
    files: WptFileCounts,
    subtests: WptSubtestCounts,
}

#[derive(Debug, Serialize)]
struct WptJsonReport {
    suite: &'static str,
    shard: Option<specs::ShardSpec>,
    jobs: usize,
    duration_ms: u64,
    files: WptFileCounts,
    subtests: WptSubtestCounts,
    areas: BTreeMap<String, WptAreaSummary>,
}

pub async fn run(cfg: &SuiteConfig, args: WptArgs) -> Result<ExitCode, String> {
    let wpt_dir = cfg.cache_dir("wpt", Some("SNOWKITE_WPT_DIR"));
    let vendor_wpt = cfg.vendor_suite_dir("wpt");
    let revision = load_revision(&vendor_wpt.join("wpt-revision.json"))?;

    let skipped = ensure_setup(
        cfg.repo_root(),
        cfg.wpt(),
        &wpt_dir,
        &revision,
        args.force_setup,
    )?;

    if args.setup_only {
        let state = if skipped { "up to date" } else { "complete" };
        println!(
            "[wpt] setup {state} ({} @ {})",
            wpt_dir.display(),
            &revision[..12]
        );
        return Ok(ExitCode::SUCCESS);
    }

    let allow_list = specs::load_allow_list(&vendor_wpt.join("wpt-tests.json"))?;
    let mut selected = specs::select_items(&allow_list, args.filter.as_deref(), &args.tests);
    if let Some(shard) = args.shard {
        selected = specs::apply_shard(&selected, shard);
    }
    if let Some(limit) = args.limit {
        selected.truncate(limit);
    }
    if selected.is_empty() {
        return Err("no allow-listed WPT tests matched selection".to_string());
    }

    let jobs = specs::resolve_jobs(args.jobs).min(selected.len()).max(1);
    let work_dir = cfg.results_dir("wpt");
    let server = WptServer::start(&wpt_dir, &work_dir).await?;
    let shard_note = args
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

    // Run V8 isolates on dedicated OS worker threads (`JsRuntime` is `!Send` and
    // `SnapshotGate` allows true multi-thread parallelism for `SnapshotKey::DomShim`).
    let outcomes = tokio::task::spawn_blocking(move || {
        execute_parallel(&selected_owned, &base_url, jobs, per_test_timeout)
    })
    .await
    .map_err(|e| format!("WPT worker pool panicked: {e}"))?;

    let duration_ms = started.elapsed().as_millis() as u64;
    server.stop().await;

    let (summary, report) = aggregate_outcomes(
        &outcomes,
        args.shard,
        jobs,
        duration_ms,
        args.timeout_ms,
        args.verbose,
    );

    println!(
        "\n[wpt] files:    {summary} ({:.2}s)",
        duration_ms as f64 / 1000.0
    );
    println!(
        "[wpt] subtests: PASS={} FAIL={} (total {})",
        report.subtests.passed, report.subtests.failed, report.subtests.total
    );

    if let Some(out_path) = args.json_out {
        write_wpt_json_report(&out_path, &report)?;
    }

    Ok(if summary.failed == 0 && summary.timed_out == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn execute_parallel(
    selected: &[String],
    base_url: &str,
    jobs: usize,
    per_test_timeout: Duration,
) -> Vec<(String, FileOutcome)> {
    let next_idx = AtomicUsize::new(0);
    let mut indexed: Vec<(usize, FileOutcome)> = Vec::with_capacity(selected.len());

    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(jobs);
        for _ in 0..jobs {
            let next_ref = &next_idx;
            handles.push(scope.spawn(move || {
                let mut local = Vec::new();
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        let msg = format!("tokio worker runtime init failed: {e}");
                        loop {
                            let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                            if idx >= selected.len() {
                                break;
                            }
                            local.push((idx, FileOutcome::Error(msg.clone())));
                        }
                        return local;
                    }
                };
                let transport = match ReqwestTransport::new() {
                    Ok(t) => t,
                    Err(e) => {
                        let msg = format!("HTTP transport init failed: {e}");
                        loop {
                            let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                            if idx >= selected.len() {
                                break;
                            }
                            local.push((idx, FileOutcome::Error(msg.clone())));
                        }
                        return local;
                    }
                };

                loop {
                    let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                    if idx >= selected.len() {
                        break;
                    }
                    let url = format!("{base_url}{}", selected[idx]);
                    let outcome =
                        rt.block_on(run_single_test(&url, transport.clone(), per_test_timeout));
                    local.push((idx, outcome));
                }
                local
            }));
        }

        for handle in handles {
            if let Ok(part) = handle.join() {
                indexed.extend(part);
            }
        }
    });

    indexed.sort_unstable_by_key(|(idx, _)| *idx);
    indexed
        .into_iter()
        .map(|(idx, outcome)| (selected[idx].clone(), outcome))
        .collect()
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
    shard: Option<specs::ShardSpec>,
    jobs: usize,
    duration_ms: u64,
    timeout_ms: u64,
    verbose: bool,
) -> (ReportSummary, WptJsonReport) {
    let mut summary = ReportSummary::default();
    let mut total_sub_passed = 0usize;
    let mut total_sub_failed = 0usize;
    let mut areas: BTreeMap<String, WptAreaSummary> = BTreeMap::new();

    for (test_path, outcome) in outcomes {
        let area = areas.entry(area_of_path(test_path)).or_default();
        area.files.total += 1;
        match outcome {
            FileOutcome::Pass {
                sub_passed,
                sub_total,
            } => {
                summary.passed += 1;
                area.files.passed += 1;
                total_sub_passed += sub_passed;
                area.subtests.passed += sub_passed;
                area.subtests.total += sub_total;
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
                area.files.failed += 1;
                let sub_failed = sub_total.saturating_sub(*sub_passed);
                total_sub_passed += sub_passed;
                total_sub_failed += sub_failed;
                area.subtests.passed += sub_passed;
                area.subtests.failed += sub_failed;
                area.subtests.total += sub_total;
                println!("FAIL  {test_path} ({sub_passed}/{sub_total}) {detail}");
            }
            FileOutcome::Timeout => {
                summary.timed_out += 1;
                area.files.timed_out += 1;
                println!("TIME  {test_path} (>{timeout_ms}ms)");
            }
            FileOutcome::Error(msg) => {
                summary.failed += 1;
                area.files.failed += 1;
                println!("ERR   {test_path} -> {msg}");
            }
        }
    }

    let report = WptJsonReport {
        suite: "wpt",
        shard,
        jobs,
        duration_ms,
        files: WptFileCounts {
            passed: summary.passed,
            failed: summary.failed,
            timed_out: summary.timed_out,
            total: summary.total(),
        },
        subtests: WptSubtestCounts {
            passed: total_sub_passed,
            failed: total_sub_failed,
            total: total_sub_passed + total_sub_failed,
        },
        areas,
    };

    (summary, report)
}

fn write_wpt_json_report(path: &Path, report: &WptJsonReport) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            xfs::ensure_dir(parent)?;
        }
    }
    let json = serde_json::to_string_pretty(report)
        .map_err(|e| format!("failed to serialize WPT report JSON: {e}"))?;
    fs::write(path, json).map_err(|e| format!("failed to write {}: {e}", path.display()))
}

fn load_revision(path: &Path) -> Result<String, String> {
    if !path.exists() {
        return Err(format!(
            "{} not found; run `cargo xtask sync` first",
            path.display()
        ));
    }
    let raw =
        fs::read_to_string(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    parse_revision(&raw)
}

fn parse_revision(raw: &str) -> Result<String, String> {
    let parsed: WptRevision =
        serde_json::from_str(raw).map_err(|e| format!("invalid wpt-revision.json: {e}"))?;
    if parsed.revision.len() != 40 || !parsed.revision.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "invalid 40-char WPT revision SHA: `{}`",
            parsed.revision
        ));
    }
    Ok(parsed.revision)
}

fn ensure_setup(
    root: &Path,
    wpt_cfg: &WptSuiteConfig,
    wpt_dir: &Path,
    revision: &str,
    force: bool,
) -> Result<bool, String> {
    if !force && git::head_sha(wpt_dir).as_deref() == Some(revision) {
        return Ok(true);
    }
    if force {
        xfs::reset_dir(wpt_dir)?;
    }
    git::fetch_commit("wpt-setup", &wpt_cfg.repo, revision, wpt_dir, root)?;
    Ok(false)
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

fn classify_page_result(raw_json: &str) -> FileOutcome {
    let parsed: WptPageResult = match serde_json::from_str(raw_json) {
        Ok(v) => v,
        Err(e) => return FileOutcome::Error(format!("invalid harness JSON: {e}")),
    };
    if !parsed.has_harness {
        return FileOutcome::Error("testharness.js did not initialize".to_string());
    }
    let sub_total = parsed.subtests.len();
    let sub_passed = parsed.subtests.iter().filter(|s| s.status == 0).count();
    if parsed.harness_status == 0 && sub_passed == sub_total && sub_total > 0 {
        return FileOutcome::Pass {
            sub_passed,
            sub_total,
        };
    }

    let mut detail = format!("harness={}", parsed.harness_status);
    if let Some(msg) = parsed.harness_message.as_deref() {
        detail.push_str(&format!(" [{}]", truncate(msg, 80)));
    }
    if let Some(first_fail) = parsed.subtests.iter().find(|s| s.status != 0) {
        let msg = first_fail.message.as_deref().unwrap_or("");
        detail.push_str(&format!(
            " firstFail=\"{}\": {}",
            truncate(&first_fail.name, 40),
            truncate(msg, 80)
        ));
    }
    FileOutcome::Fail {
        sub_passed,
        sub_total,
        detail,
    }
}

fn first_line(s: &str) -> String {
    truncate(s.lines().next().unwrap_or(s), 120)
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push_str("...");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_parser_validates_40_hex_sha() {
        let ok = r#"{"revision": "6efb1b12b95725c026cb1f5a451138345cfca937"}"#;
        assert_eq!(
            parse_revision(ok).unwrap(),
            "6efb1b12b95725c026cb1f5a451138345cfca937"
        );
        assert!(parse_revision(r#"{"revision": "short"}"#).is_err());
    }

    #[test]
    fn classify_page_result_distinguishes_pass_fail_and_missing_harness() {
        let pass = r#"{"has_harness":true,"harness_status":0,"harness_message":null,"subtests":[{"name":"a","status":0,"message":null}]}"#;
        assert_eq!(
            classify_page_result(pass),
            FileOutcome::Pass {
                sub_passed: 1,
                sub_total: 1,
            }
        );

        let fail = r#"{"has_harness":true,"harness_status":0,"harness_message":null,"subtests":[{"name":"a","status":0,"message":null},{"name":"b","status":1,"message":"boom"}]}"#;
        assert!(matches!(
            classify_page_result(fail),
            FileOutcome::Fail {
                sub_passed: 1,
                sub_total: 2,
                ..
            }
        ));

        let missing =
            r#"{"has_harness":false,"harness_status":-1,"harness_message":null,"subtests":[]}"#;
        assert!(matches!(
            classify_page_result(missing),
            FileOutcome::Error(_)
        ));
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
        let shard = Some(specs::ShardSpec { index: 1, total: 8 });
        let (summary, report) = aggregate_outcomes(&outcomes, shard, 4, 1234, 5000, false);

        assert_eq!(summary.passed, 1);
        assert_eq!(summary.failed, 1);
        assert_eq!(summary.timed_out, 1);
        assert_eq!(report.files.total, 3);
        assert_eq!(report.subtests.passed, 4);
        assert_eq!(report.subtests.failed, 3);
        assert_eq!(report.subtests.total, 7);
        assert_eq!(report.areas["dom"].files.passed, 1);
        assert_eq!(report.areas["dom"].files.failed, 1);
        assert_eq!(report.areas["xhr"].files.timed_out, 1);
    }
}
