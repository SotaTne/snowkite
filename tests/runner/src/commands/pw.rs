//! `cargo suite pw` — upstream Playwright page test suite runner.

use std::fs;
use std::path::Path;
use std::process::ExitCode;

use serde::{Deserialize, Serialize};

use crate::actions::report::ReportSummary;
use crate::actions::server::RunningServer;
use crate::actions::{fs as xfs, git, node, specs, stamp};
use crate::cli::PwArgs;
use crate::config::{PwSuiteConfig, SuiteConfig};

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PwStamp {
    tag: String,
    #[serde(rename = "patchesSha256")]
    patches_sha256: String,
}

#[derive(Debug, Deserialize)]
struct PlaywrightReport {
    #[serde(default)]
    suites: Vec<ReportSuite>,
}

#[derive(Debug, Deserialize)]
struct ReportSuite {
    #[serde(default)]
    specs: Vec<ReportSpec>,
    #[serde(default)]
    suites: Vec<ReportSuite>,
}

#[derive(Debug, Deserialize)]
struct ReportSpec {
    #[serde(default)]
    tests: Vec<ReportTest>,
}

#[derive(Debug, Deserialize)]
struct ReportTest {
    #[serde(default)]
    status: String,
    #[serde(default)]
    results: Vec<ReportResult>,
}

#[derive(Debug, Deserialize)]
struct ReportResult {
    #[serde(default)]
    status: String,
}

pub async fn run(cfg: &SuiteConfig, args: PwArgs) -> Result<ExitCode, String> {
    let pw_dir = cfg.cache_dir("playwright", Some("SNOWKITE_PW_DIR"));
    let vendor_pw = cfg.vendor_suite_dir("pw");
    let skipped = ensure_setup(
        cfg.repo_root(),
        cfg.pw(),
        &pw_dir,
        &vendor_pw.join("patches"),
        args.force_setup,
    )?;

    if args.setup_only {
        let state = if skipped { "up to date" } else { "complete" };
        println!("[pw] setup {state} ({})", pw_dir.display());
        return Ok(ExitCode::SUCCESS);
    }

    let allow_list = specs::load_allow_list(&vendor_pw.join("pw-tests.json"))?;
    let requested: Vec<String> = args.spec.into_iter().chain(args.specs).collect();
    let mut selected = specs::select_items(&allow_list, args.filter.as_deref(), &requested);
    if let Some(shard) = args.shard {
        selected = specs::apply_shard(&selected, shard);
    }
    if selected.is_empty() {
        return Err("no allow-listed Playwright specs matched selection".to_string());
    }

    let jobs = specs::resolve_jobs(args.jobs);
    let out_dir = cfg.results_dir("pw");
    xfs::ensure_dir(&out_dir)?;
    let json_out = out_dir.join("report.json");
    let _ = fs::remove_file(&json_out);

    let server = RunningServer::start().await?;
    let shard_note = args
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

    let started = std::time::Instant::now();
    let json_out_str = json_out.to_string_lossy().into_owned();
    let status = node::run_node(
        &pw_dir,
        &node_args,
        &[
            ("PWPAGE_IMPL", "kitesurf"),
            ("KITESURF_WS", server.ws_endpoint()),
            ("PWTEST_JSON_OUTPUT", &json_out_str),
        ],
    )
    .await?;
    let duration_ms = started.elapsed().as_millis() as u64;
    server.stop().await;

    if json_out.exists() {
        let raw = fs::read_to_string(&json_out)
            .map_err(|e| format!("failed to read {}: {e}", json_out.display()))?;
        let summary = summarize_report(&raw)?;
        println!(
            "\n[pw] summary: {summary} ({:.2}s)",
            duration_ms as f64 / 1000.0
        );
        if let Some(out_path) = args.json_out {
            write_pw_json_report(&out_path, args.shard, jobs, duration_ms, &summary)?;
        }
    }

    Ok(if status.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[derive(Serialize)]
struct PwJsonReport {
    suite: &'static str,
    shard: Option<specs::ShardSpec>,
    jobs: usize,
    duration_ms: u64,
    passed: usize,
    failed: usize,
    timed_out: usize,
    skipped: usize,
    total: usize,
}

fn write_pw_json_report(
    path: &Path,
    shard: Option<specs::ShardSpec>,
    jobs: usize,
    duration_ms: u64,
    summary: &ReportSummary,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            xfs::ensure_dir(parent)?;
        }
    }
    let report = PwJsonReport {
        suite: "pw",
        shard,
        jobs,
        duration_ms,
        passed: summary.passed,
        failed: summary.failed,
        timed_out: summary.timed_out,
        skipped: summary.skipped,
        total: summary.total(),
    };
    let json = serde_json::to_string_pretty(&report)
        .map_err(|e| format!("failed to serialize PW report JSON: {e}"))?;
    fs::write(path, json).map_err(|e| format!("failed to write {}: {e}", path.display()))
}

fn ensure_setup(
    root: &Path,
    pw_cfg: &PwSuiteConfig,
    pw_dir: &Path,
    patch_dir: &Path,
    force: bool,
) -> Result<bool, String> {
    let patches = git::list_patches(patch_dir)?;
    let expected = PwStamp {
        tag: pw_cfg.tag.clone(),
        patches_sha256: stamp::hash_files(&patches)?,
    };
    let cli_path = pw_dir.join("packages/playwright/cli.js");

    if !force && cli_path.exists() && stamp::matches(pw_dir, &expected) {
        return Ok(true);
    }
    if !force && cli_path.exists() {
        println!("[pw-setup] stamp mismatch (tag or patches changed) — rebuilding cache");
    }

    xfs::reset_dir(pw_dir)?;
    git::clone_tag("pw-setup", &pw_cfg.repo, &pw_cfg.tag, pw_dir, root)?;
    git::apply_patches("pw-setup", &patches, pw_dir)?;
    node::npm_ci("pw-setup", pw_dir)?;
    node::npm_run("pw-setup", "build", pw_dir)?;

    stamp::write(pw_dir, &expected)?;
    println!(
        "[pw-setup] ready: playwright {} in {}",
        pw_cfg.tag,
        pw_dir.display()
    );
    Ok(false)
}

fn summarize_report(raw: &str) -> Result<ReportSummary, String> {
    let report: PlaywrightReport =
        serde_json::from_str(raw).map_err(|e| format!("invalid Playwright JSON report: {e}"))?;
    let mut summary = ReportSummary::default();
    for suite in &report.suites {
        walk_suite(suite, &mut summary);
    }
    Ok(summary)
}

fn walk_suite(suite: &ReportSuite, summary: &mut ReportSummary) {
    for spec in &suite.specs {
        for test in &spec.tests {
            let status = test
                .results
                .last()
                .map(|r| r.status.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(test.status.as_str());
            match status {
                "passed" | "expected" => summary.passed += 1,
                "timedOut" => summary.timed_out += 1,
                "skipped" => summary.skipped += 1,
                "failed" | "unexpected" => summary.failed += 1,
                _ => summary.other += 1,
            }
        }
    }
    for child in &suite.suites {
        walk_suite(child, summary);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_summary_counts_nested_suites() {
        let raw = r#"{
            "suites": [{
                "specs": [{"tests": [{"results": [{"status": "passed"}]}]}],
                "suites": [{
                    "specs": [{
                        "tests": [
                            {"results": [{"status": "failed"}]},
                            {"results": [{"status": "timedOut"}]},
                            {"status": "skipped", "results": []}
                        ]
                    }]
                }]
            }]
        }"#;
        let summary = summarize_report(raw).unwrap();
        assert_eq!(
            summary,
            ReportSummary {
                passed: 1,
                failed: 1,
                timed_out: 1,
                skipped: 1,
                other: 0,
            }
        );
        assert_eq!(
            summary.to_string(),
            "PASS=1 FAIL=1 TIMEOUT=1 SKIP=1 (total 4)"
        );
    }
}
