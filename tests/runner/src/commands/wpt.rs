//! `cargo suite wpt` — in-process Web Platform Tests (WPT) runner using `snowkite-runtime`.

use std::fs;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use serde::Deserialize;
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

const WPT_DISPATCH_LOAD_JS: &str = r#"(() => {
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
    if let Some(limit) = args.limit {
        selected.truncate(limit);
    }
    if selected.is_empty() {
        return Err("no allow-listed WPT tests matched selection".to_string());
    }

    let work_dir = cfg.results_dir("wpt");
    let server = WptServer::start(&wpt_dir, &work_dir).await?;
    println!(
        "[wpt] running {} test(s) against {}{}",
        selected.len(),
        server.base_url(),
        if server.is_external() {
            " (external)"
        } else {
            ""
        }
    );

    let per_test_timeout = Duration::from_millis(args.timeout_ms);
    let mut summary = ReportSummary::default();
    let mut total_sub_passed = 0usize;
    let mut total_sub_failed = 0usize;

    for test_path in &selected {
        let url = format!("{}{}", server.base_url(), test_path);
        let outcome = run_single_test(&url, per_test_timeout).await;
        match outcome {
            FileOutcome::Pass {
                sub_passed,
                sub_total,
            } => {
                summary.passed += 1;
                total_sub_passed += sub_passed;
                if args.verbose {
                    println!("PASS  {test_path} ({sub_passed}/{sub_total})");
                }
            }
            FileOutcome::Fail {
                sub_passed,
                sub_total,
                detail,
            } => {
                summary.failed += 1;
                total_sub_passed += sub_passed;
                total_sub_failed += sub_total.saturating_sub(sub_passed);
                println!("FAIL  {test_path} ({sub_passed}/{sub_total}) {detail}");
            }
            FileOutcome::Timeout => {
                summary.timed_out += 1;
                println!("TIME  {test_path} (>{}ms)", args.timeout_ms);
            }
            FileOutcome::Error(msg) => {
                summary.failed += 1;
                println!("ERR   {test_path} -> {msg}");
            }
        }
    }

    server.stop().await;

    println!("\n[wpt] files:    {summary}");
    println!(
        "[wpt] subtests: PASS={total_sub_passed} FAIL={total_sub_failed} (total {})",
        total_sub_passed + total_sub_failed
    );

    Ok(if summary.failed == 0 && summary.timed_out == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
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

async fn run_single_test(url: &str, per_test_timeout: Duration) -> FileOutcome {
    let transport = match ReqwestTransport::new() {
        Ok(t) => t,
        Err(e) => return FileOutcome::Error(format!("HTTP transport init failed: {e}")),
    };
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

    if let Err(e) = page.eval_to_string(WPT_DISPATCH_LOAD_JS) {
        return FileOutcome::Error(first_line(&e.to_string()));
    }

    let already_done = page
        .eval_to_string("Boolean(globalThis.__snowkite_wpt_result)")
        .ok()
        .is_some_and(|v| v == "true");

    if !already_done {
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
}
