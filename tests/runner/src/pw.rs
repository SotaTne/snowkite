//! Upstream Playwright suite setup (with content-hashed stamp caching) and execution.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, ExitCode};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::process::Command as AsyncCommand;

use crate::cli::PwArgs;
use crate::server::RunningServer;

const PW_REPO: &str = "https://github.com/microsoft/playwright.git";
const PW_TAG: &str = "v1.62.0";
const STAMP_FILE: &str = ".snowkite-stamp.json";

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

pub async fn run(root: &Path, args: PwArgs) -> Result<ExitCode, String> {
    let pw_dir = resolve_pw_dir(root);
    let patch_dir = root.join("vendor/tests/pw/patches");
    let skipped = ensure_setup(root, &pw_dir, &patch_dir, args.force_setup)?;

    if args.setup_only {
        let state = if skipped { "up to date" } else { "complete" };
        println!("[pw] setup {state} ({})", pw_dir.display());
        return Ok(ExitCode::SUCCESS);
    }

    let allow_list = load_allow_list(&root.join("vendor/tests/pw/pw-tests.json"))?;
    let mut requested: Vec<String> = args.spec;
    requested.extend(args.specs);

    let selected = select_specs(&allow_list, args.filter.as_deref(), &requested);
    if selected.is_empty() {
        return Err("no allow-listed Playwright specs matched selection".to_string());
    }

    let out_dir = root.join("tests/.cache/pw-results");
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

fn resolve_pw_dir(root: &Path) -> PathBuf {
    match std::env::var("SNOWKITE_PW_DIR") {
        Ok(dir) if !dir.trim().is_empty() => PathBuf::from(dir),
        _ => root.join("tests/.cache/playwright"),
    }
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

fn compute_stamp(tag: &str, patches: &[PathBuf]) -> Result<PwStamp, String> {
    let mut hasher = Sha256::new();
    for path in patches {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("non-UTF-8 patch filename: {}", path.display()))?;
        let bytes =
            fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        hasher.update(name.as_bytes());
        hasher.update([0]);
        hasher.update(&bytes);
        hasher.update([0]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(PwStamp {
        tag: tag.to_string(),
        patches_sha256: hex,
    })
}

fn ensure_setup(root: &Path, pw_dir: &Path, patch_dir: &Path, force: bool) -> Result<bool, String> {
    let patches = list_patches(patch_dir)?;
    let expected = compute_stamp(PW_TAG, &patches)?;
    let cli_path = pw_dir.join("packages/playwright/cli.js");
    let stamp_path = pw_dir.join(STAMP_FILE);

    if !force && cli_path.exists() {
        if let Ok(raw) = fs::read_to_string(&stamp_path) {
            if let Ok(current) = serde_json::from_str::<PwStamp>(&raw) {
                if current == expected {
                    return Ok(true);
                }
            }
        }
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
        "[pw-setup] cloning {PW_REPO} @ {PW_TAG} (depth=1) -> {}",
        pw_dir.display()
    );
    run_checked(
        "git",
        &[
            "clone",
            "--depth=1",
            "--branch",
            PW_TAG,
            "--single-branch",
            PW_REPO,
            &pw_dir.to_string_lossy(),
        ],
        root,
    )?;

    for patch in &patches {
        let name = patch.file_name().and_then(|n| n.to_str()).unwrap_or("");
        println!("[pw-setup] applying {name}");
        run_checked(
            "git",
            &["apply", "--whitespace=nowarn", &patch.to_string_lossy()],
            pw_dir,
        )?;
    }

    println!("[pw-setup] npm ci");
    run_checked("npm", &["ci"], pw_dir)?;

    println!("[pw-setup] npm run build");
    run_checked("npm", &["run", "build"], pw_dir)?;

    let serialized = serde_json::to_string_pretty(&expected)
        .map_err(|e| format!("failed to serialize stamp: {e}"))?;
    fs::write(&stamp_path, format!("{serialized}\n"))
        .map_err(|e| format!("failed to write {}: {e}", stamp_path.display()))?;
    println!(
        "[pw-setup] ready: playwright {PW_TAG} in {}",
        pw_dir.display()
    );
    Ok(false)
}

fn run_checked(cmd: &str, args: &[&str], cwd: &Path) -> Result<(), String> {
    let status = StdCommand::new(cmd)
        .args(args)
        .current_dir(cwd)
        .env("NPM_TOKEN", std::env::var("NPM_TOKEN").unwrap_or_default())
        .status()
        .map_err(|e| format!("[pw-setup] failed to run `{cmd}`: {e}"))?;
    if !status.success() {
        return Err(format!(
            "[pw-setup] `{cmd} {}` failed with status {status}",
            args.join(" ")
        ));
    }
    Ok(())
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
