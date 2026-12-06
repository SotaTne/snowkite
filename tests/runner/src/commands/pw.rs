//! `cargo suite pw` — upstream Playwright page test suite runner.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde::{Deserialize, Serialize};
use tokio::process::Command as AsyncCommand;

use crate::actions::process::run_checked;
use crate::actions::server::RunningServer;
use crate::actions::stamp;
use crate::cli::PwArgs;
use crate::config::{PwSuiteConfig, SuiteConfig};

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PwStamp {
    tag: String,
    #[serde(rename = "patchesSha256")]
    patches_sha256: String,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum AllowListEntry {
    File(String),
    Detailed { file: String },
}

impl AllowListEntry {
    fn file(&self) -> &str {
        match self {
            Self::File(f) | Self::Detailed { file: f } => f,
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ReportSummary {
    passed: usize,
    failed: usize,
    timed_out: usize,
    skipped: usize,
    other: usize,
}

impl ReportSummary {
    fn total(&self) -> usize {
        self.passed + self.failed + self.timed_out + self.skipped + self.other
    }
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
    let patch_dir = vendor_pw.join("patches");
    let skipped = ensure_setup(
        cfg.repo_root(),
        cfg.pw(),
        &pw_dir,
        &patch_dir,
        args.force_setup,
    )?;

    if args.setup_only {
        let state = if skipped { "up to date" } else { "complete" };
        println!("[pw] setup {state} ({})", pw_dir.display());
        return Ok(ExitCode::SUCCESS);
    }

    let allow_list = load_allow_list(&vendor_pw.join("pw-tests.json"))?;
    let mut requested: Vec<String> = args.spec;
    requested.extend(args.specs);

    let selected = select_specs(&allow_list, args.filter.as_deref(), &requested);
    if selected.is_empty() {
        return Err("no allow-listed Playwright specs matched selection".to_string());
    }

    let out_dir = cfg.results_dir("pw");
    fs::create_dir_all(&out_dir)
        .map_err(|e| format!("failed to create {}: {e}", out_dir.display()))?;
    let json_out = out_dir.join("report.json");
    let _ = fs::remove_file(&json_out);

    let server = RunningServer::start().await?;
    println!(
        "[pw] running {} spec(s) against {}{}",
        selected.len(),
        server.ws_endpoint(),
        if server.is_external() {
            " (external)"
        } else {
            ""
        }
    );

    let mut cmd = AsyncCommand::new("node");
    cmd.current_dir(&pw_dir)
        .arg("packages/playwright/cli.js")
        .arg("test")
        .arg("--config=tests/kitesurf/playwright.config.ts")
        .args(&selected)
        .env("NPM_TOKEN", std::env::var("NPM_TOKEN").unwrap_or_default())
        .env("PWPAGE_IMPL", "kitesurf")
        .env("KITESURF_WS", server.ws_endpoint())
        .env("PWTEST_JSON_OUTPUT", &json_out);

    if let Some(grep) = &args.grep {
        cmd.arg("--grep").arg(grep);
    }

    let status = cmd
        .status()
        .await
        .map_err(|e| format!("failed to launch Playwright CLI (`node`): {e}"))?;

    server.stop().await;

    if json_out.exists() {
        let raw = fs::read_to_string(&json_out)
            .map_err(|e| format!("failed to read {}: {e}", json_out.display()))?;
        let summary = summarize_report(&raw)?;
        println!(
            "\n[pw] summary: PASS={} FAIL={} TIMEOUT={} SKIP={} (total {})",
            summary.passed,
            summary.failed,
            summary.timed_out,
            summary.skipped,
            summary.total()
        );
    }

    Ok(if status.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn list_patches(patch_dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !patch_dir.exists() {
        return Err(format!(
            "Playwright patches not found at {}; run `cargo xtask sync` first",
            patch_dir.display()
        ));
    }
    let mut patches: Vec<PathBuf> = fs::read_dir(patch_dir)
        .map_err(|e| format!("failed to read {}: {e}", patch_dir.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("patch"))
        .collect();
    patches.sort();
    Ok(patches)
}

fn ensure_setup(
    root: &Path,
    pw_cfg: &PwSuiteConfig,
    pw_dir: &Path,
    patch_dir: &Path,
    force: bool,
) -> Result<bool, String> {
    let patches = list_patches(patch_dir)?;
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

    if pw_dir.exists() {
        println!("[pw-setup] removing existing {}", pw_dir.display());
        fs::remove_dir_all(pw_dir)
            .map_err(|e| format!("failed to remove {}: {e}", pw_dir.display()))?;
    }
    if let Some(parent) = pw_dir.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }

    println!(
        "[pw-setup] cloning {} @ {} (depth=1) -> {}",
        pw_cfg.repo,
        pw_cfg.tag,
        pw_dir.display()
    );
    run_checked(
        "pw-setup",
        "git",
        &[
            "clone",
            "--depth=1",
            "--branch",
            &pw_cfg.tag,
            "--single-branch",
            &pw_cfg.repo,
            &pw_dir.to_string_lossy(),
        ],
        root,
    )?;

    for patch in &patches {
        let name = patch.file_name().and_then(|n| n.to_str()).unwrap_or("");
        println!("[pw-setup] applying {name}");
        run_checked(
            "pw-setup",
            "git",
            &["apply", "--whitespace=nowarn", &patch.to_string_lossy()],
            pw_dir,
        )?;
    }

    println!("[pw-setup] npm ci");
    run_checked("pw-setup", "npm", &["ci"], pw_dir)?;

    println!("[pw-setup] npm run build");
    run_checked("pw-setup", "npm", &["run", "build"], pw_dir)?;

    stamp::write(pw_dir, &expected)?;
    println!(
        "[pw-setup] ready: playwright {} in {}",
        pw_cfg.tag,
        pw_dir.display()
    );
    Ok(false)
}

fn load_allow_list(path: &Path) -> Result<Vec<String>, String> {
    if !path.exists() {
        return Err(format!(
            "{} not found; run `cargo xtask sync` first",
            path.display()
        ));
    }
    let raw =
        fs::read_to_string(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    parse_allow_list(&raw)
}

fn parse_allow_list(raw: &str) -> Result<Vec<String>, String> {
    let entries: Vec<AllowListEntry> =
        serde_json::from_str(raw).map_err(|e| format!("invalid pw-tests.json: {e}"))?;
    Ok(entries.into_iter().map(|e| e.file().to_string()).collect())
}

fn select_specs(allow_list: &[String], filter: Option<&str>, requested: &[String]) -> Vec<String> {
    let want: Option<HashSet<&str>> = if requested.is_empty() {
        None
    } else {
        Some(requested.iter().map(String::as_str).collect())
    };
    allow_list
        .iter()
        .filter(|file| filter.is_none_or(|sub| file.contains(sub)))
        .filter(|file| want.as_ref().is_none_or(|set| set.contains(file.as_str())))
        .cloned()
        .collect()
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
    fn allow_list_parses_strings_and_objects() {
        let raw = r#"["page-basic.spec.ts", {"file": "page-evaluate.spec.ts", "only": ["smoke"]}]"#;
        let parsed = parse_allow_list(raw).unwrap();
        assert_eq!(parsed, vec!["page-basic.spec.ts", "page-evaluate.spec.ts"]);

        let filtered = select_specs(&parsed, Some("eval"), &[]);
        assert_eq!(filtered, vec!["page-evaluate.spec.ts"]);

        let exact = select_specs(&parsed, None, &["page-basic.spec.ts".to_string()]);
        assert_eq!(exact, vec!["page-basic.spec.ts"]);
    }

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
        assert_eq!(summary.total(), 4);
    }
}
