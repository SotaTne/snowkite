//! In-process Snowkite CDP server lifecycle for external test suites.

use snowkite_cdp::{CdpConnection, CdpServer};
use snowkite_io_std::{ReqwestTransport, TokioClock};
use snowkite_runtime::Browser;
use snowkite_state_std::MemoryStateProvider;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// A running Snowkite CDP endpoint — either hosted in-process on an ephemeral
/// loopback port or attached to an external `SNOWKITE_CDP_WS` URL.
pub struct RunningCdpServer {
    ws_endpoint: String,
    external: bool,
    shutdown: Option<oneshot::Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

impl RunningCdpServer {
    /// Start an in-process `CdpServer` on `127.0.0.1:0`, or attach to
    /// `SNOWKITE_CDP_WS` if set in the environment.
    pub async fn start() -> Result<Self, String> {
        if let Ok(external_ws) = std::env::var("SNOWKITE_CDP_WS") {
            if !external_ws.trim().is_empty() {
                return Ok(Self {
                    ws_endpoint: external_ws,
                    external: true,
                    shutdown: None,
                    handle: None,
                });
            }
        }

        let server = CdpServer::bind("127.0.0.1:0", || {
            let transport = ReqwestTransport::new().expect("failed to build ReqwestTransport");
            let browser = Browser::new(MemoryStateProvider::new(), transport);
            CdpConnection::new(browser, TokioClock::new())
        })
        .await
        .map_err(|e| format!("failed to bind in-process CDP server: {e}"))?;

        let ws_endpoint = server.ws_url().to_string();
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let handle = tokio::spawn(async move {
            let _ = server
                .serve_until(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        Ok(Self {
            ws_endpoint,
            external: false,
            shutdown: Some(shutdown_tx),
            handle: Some(handle),
        })
    }

    pub fn ws_endpoint(&self) -> &str {
        &self.ws_endpoint
    }

    pub fn is_external(&self) -> bool {
        self.external
    }

    pub async fn stop(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.await;
        }
    }
}

impl Drop for RunningCdpServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}
