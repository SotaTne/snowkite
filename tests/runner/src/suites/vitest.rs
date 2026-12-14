//! One isolated page per Vitest file. The pool owns bundling and reporting.

use std::io;
use std::process::ExitCode;

use snowkite_io_std::{ReqwestTransport, TokioClock};
use snowkite_runtime::{run_until, Browser, EventLoopOptions, Page};
use snowkite_state_std::MemoryStateProvider;

pub async fn run() -> Result<ExitCode, String> {
    let source = io::read_to_string(io::stdin()).map_err(|e| e.to_string())?;
    let transport = ReqwestTransport::new().map_err(|e| e.to_string())?;
    let mut browser = Browser::new(MemoryStateProvider::new(), transport);
    let mut page = Page::load(
        "https://snowkite.test/".parse().expect("valid test URL"),
        "<!doctype html><body></body>",
        "",
    )
    .map_err(|e| e.to_string())?;
    page.eval(&source).map_err(|e| e.to_string())?;
    run_until(
        &mut browser,
        &TokioClock::new(),
        &mut page,
        EventLoopOptions::default(),
        |page| Ok(page.eval_to_string("typeof globalThis.__snowkiteResult")? == "string"),
    )
    .await
    .map_err(|e| e.to_string())?;
    let rejections = page.take_unhandled_rejections();
    if !rejections.is_empty() {
        return Err(format!("Unhandled rejection: {}", rejections.join("\n")));
    }
    let result = page
        .eval_to_string("globalThis.__snowkiteResult")
        .map_err(|e| e.to_string())?;
    if result == "undefined" {
        return Err(
            "Vitest did not finish before the page became idle or reached its turn limit".into(),
        );
    }
    println!("{result}");
    Ok(ExitCode::SUCCESS)
}
