//! Temporary standalone Snowkite CDP server for Playwright / Puppeteer / DevTools testing.
//!
//! NOTE: This example is a temporary entrypoint to keep `snowkite-cdp` free of
//! runtime/IO binary dependencies during early development, and is intended to
//! be replaced once a dedicated CLI crate is introduced.
//!
//! Run with:
//!   cargo run -p snowkite-cdp --features server --example cdp_server

use snowkite_cdp::{CdpConnection, CdpServer};
use snowkite_io_std::{ReqwestTransport, TokioClock};
use snowkite_runtime::Browser;
use snowkite_state_std::MemoryStateProvider;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let addr = std::env::var("SNOWKITE_CDP_ADDR").unwrap_or_else(|_| "127.0.0.1:9222".to_string());
    let server = CdpServer::bind(&addr, || {
        let transport = ReqwestTransport::new().expect("failed to build ReqwestTransport");
        let browser = Browser::new(MemoryStateProvider::new(), transport);
        CdpConnection::new(browser, TokioClock::new())
    })
    .await?;

    println!("SNOWKITE_CDP_HTTP={}", server.http_url());
    println!("SNOWKITE_CDP_WS={}", server.ws_url());

    server.serve().await?;
    Ok(())
}
