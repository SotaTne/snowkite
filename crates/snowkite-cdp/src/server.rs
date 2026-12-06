//! Optional `axum`-backed WebSocket + HTTP `/json/version` discovery server
//! exposing [`CdpConnection`] to external clients such as Playwright and Puppeteer.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use snowkite_io::{Clock, HttpTransport};
use snowkite_state::StateProvider;
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use crate::connection::CdpConnection;

const BROWSER_WS_PATH: &str = "/devtools/browser/snowkite";

#[derive(Debug, Serialize)]
struct DiscoveryVersion {
    #[serde(rename = "Browser")]
    browser: &'static str,
    #[serde(rename = "Protocol-Version")]
    protocol_version: &'static str,
    #[serde(rename = "User-Agent")]
    user_agent: &'static str,
    #[serde(rename = "V8-Version")]
    v8_version: &'static str,
    #[serde(rename = "webSocketDebuggerUrl")]
    web_socket_debugger_url: String,
}

type WorkerChannels = (
    mpsc::UnboundedSender<String>,
    mpsc::UnboundedReceiver<String>,
);
type SpawnWorkerFn = Arc<dyn Fn() -> WorkerChannels + Send + Sync>;

#[derive(Clone)]
struct ServerState {
    ws_url: String,
    spawn_worker: SpawnWorkerFn,
}

/// Build an embeddable `axum::Router` serving CDP discovery (`/json/version`,
/// `/json/list`, `/json`) and the browser WebSocket endpoint.
pub fn cdp_router<F, S, T, C>(ws_url: impl Into<String>, make_connection: F) -> Router
where
    F: Fn() -> CdpConnection<S, T, C> + Send + Sync + 'static,
    S: StateProvider + 'static,
    T: HttpTransport + 'static,
    C: Clock + 'static,
{
    let state = ServerState {
        ws_url: ws_url.into(),
        spawn_worker: make_worker_spawner(make_connection),
    };
    Router::new()
        .route("/json/version", get(get_version))
        .route("/json/version/", get(get_version))
        .route("/json/list", get(|| async { Json([(); 0]) }))
        .route("/json/list/", get(|| async { Json([(); 0]) }))
        .route("/json", get(|| async { Json([(); 0]) }))
        .route(BROWSER_WS_PATH, get(ws_upgrade))
        .with_state(state)
}

/// Standalone `axum`-backed CDP WebSocket + HTTP discovery server.
///
/// Each accepted WebSocket connection spawns a dedicated OS thread hosting its
/// own [`CdpConnection`] on a single-threaded Tokio runtime, bridged via
/// `mpsc` channels so `!Send` V8 `OwnedIsolate` handles stay strictly
/// thread-local with zero `unsafe`.
pub struct CdpServer {
    listener: TcpListener,
    local_addr: SocketAddr,
    ws_url: String,
    router: Router,
}

impl CdpServer {
    /// Bind a new CDP server to `addr` (pass `"127.0.0.1:0"` for an ephemeral port).
    pub async fn bind<F, S, T, C>(
        addr: impl tokio::net::ToSocketAddrs,
        make_connection: F,
    ) -> io::Result<Self>
    where
        F: Fn() -> CdpConnection<S, T, C> + Send + Sync + 'static,
        S: StateProvider + 'static,
        T: HttpTransport + 'static,
        C: Clock + 'static,
    {
        let listener = TcpListener::bind(addr).await?;
        let local_addr = listener.local_addr()?;
        let ws_url = format!("ws://{local_addr}{BROWSER_WS_PATH}");
        let router = cdp_router(ws_url.clone(), make_connection);
        Ok(Self {
            listener,
            local_addr,
            ws_url,
            router,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn http_url(&self) -> String {
        format!("http://{}", self.local_addr)
    }

    pub fn ws_url(&self) -> &str {
        &self.ws_url
    }

    pub fn router(&self) -> Router {
        self.router.clone()
    }

    /// Accept incoming HTTP discovery and WebSocket connections indefinitely.
    pub async fn serve(self) -> io::Result<()> {
        axum::serve(self.listener, self.router).await
    }

    /// Accept incoming connections until `shutdown` resolves.
    pub async fn serve_until(
        self,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> io::Result<()> {
        axum::serve(self.listener, self.router)
            .with_graceful_shutdown(shutdown)
            .await
    }
}

fn make_worker_spawner<F, S, T, C>(make_connection: F) -> SpawnWorkerFn
where
    F: Fn() -> CdpConnection<S, T, C> + Send + Sync + 'static,
    S: StateProvider + 'static,
    T: HttpTransport + 'static,
    C: Clock + 'static,
{
    let factory = Arc::new(make_connection);
    Arc::new(move || {
        let (in_tx, mut in_rx) = mpsc::unbounded_channel::<String>();
        let (out_tx, out_rx) = mpsc::unbounded_channel::<String>();
        let factory = Arc::clone(&factory);

        std::thread::spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            rt.block_on(async move {
                let mut cdp = factory();
                while let Some(raw) = in_rx.recv().await {
                    for frame in cdp.handle_raw(&raw).await {
                        if out_tx.send(frame.to_json_string()).is_err() {
                            return;
                        }
                    }
                }
            });
        });

        (in_tx, out_rx)
    })
}

async fn get_version(State(state): State<ServerState>) -> Json<DiscoveryVersion> {
    Json(DiscoveryVersion {
        browser: "Snowkite/0.1",
        protocol_version: "1.3",
        user_agent: "Snowkite/0.1",
        v8_version: "V8",
        web_socket_debugger_url: state.ws_url,
    })
}

async fn ws_upgrade(ws: WebSocketUpgrade, State(state): State<ServerState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws(socket, state.spawn_worker))
}

async fn handle_ws(socket: WebSocket, spawn_worker: SpawnWorkerFn) {
    let (in_tx, mut out_rx) = spawn_worker();
    let (mut ws_tx, mut ws_rx) = socket.split();

    loop {
        tokio::select! {
            incoming = ws_rx.next() => match incoming {
                Some(Ok(Message::Text(text))) => {
                    if in_tx.send(text.to_string()).is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
            outgoing = out_rx.recv() => match outgoing {
                Some(text) => {
                    if ws_tx.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                None => break,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::{ready, Ready};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use serde_json::{json, Value};
    use snowkite_io::{HttpError, HttpRequest, HttpResponse, StatusCode};
    use snowkite_runtime::Browser;
    use snowkite_state_std::MemoryStateProvider;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio_tungstenite::tungstenite::Message as ClientMessage;

    use super::*;

    struct MockTransport;

    impl HttpTransport for MockTransport {
        type Future<'a> = Ready<Result<HttpResponse, HttpError>>;

        fn send(&self, request: HttpRequest) -> Self::Future<'_> {
            match request.url.as_str() {
                "https://ws-e2e.test/" => ready(Ok(HttpResponse {
                    status: StatusCode::OK,
                    headers: vec![("content-type".into(), "text/html".into())],
                    set_cookies: vec![],
                    location: None,
                    body: br#"<!doctype html><html><head><title>WS E2E</title></head><body><h1>Hello CDP</h1></body></html>"#
                        .to_vec(),
                })),
                other => ready(Err(HttpError::new(format!("unexpected URL: {other}")))),
            }
        }
    }

    #[derive(Default)]
    struct VirtualClock(AtomicU64);

    impl Clock for VirtualClock {
        type Sleep<'a> = Ready<()>;

        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::Relaxed)
        }

        fn sleep(&self, duration: Duration) -> Self::Sleep<'_> {
            let delta = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
            self.0.fetch_add(delta, Ordering::Relaxed);
            ready(())
        }
    }

    async fn http_get_json(addr: SocketAddr, path: &str) -> Value {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).await.unwrap();
        let (_, body) = raw.split_once("\r\n\r\n").expect("valid HTTP response");
        serde_json::from_str(body).expect("valid JSON body")
    }

    async fn ws_call(
        ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
        id: u64,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Value {
        let mut req = json!({ "id": id, "method": method, "params": params });
        if let Some(sid) = session_id {
            req["sessionId"] = json!(sid);
        }
        ws.send(ClientMessage::Text(req.to_string().into()))
            .await
            .unwrap();

        loop {
            let msg = ws.next().await.unwrap().unwrap();
            if let ClientMessage::Text(text) = msg {
                let parsed: Value = serde_json::from_str(&text).unwrap();
                if parsed.get("id").and_then(Value::as_u64) == Some(id) {
                    return parsed;
                }
            }
        }
    }

    #[tokio::test]
    async fn cdp_server_serves_discovery_and_runs_websocket_session() {
        let server = CdpServer::bind("127.0.0.1:0", || {
            let browser = Browser::new(MemoryStateProvider::new(), MockTransport);
            CdpConnection::new(browser, VirtualClock::default())
        })
        .await
        .unwrap();

        let addr = server.local_addr();
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let server_task = tokio::spawn(async move {
            let _ = server
                .serve_until(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        // 1. Discover WebSocket URL via HTTP GET /json/version
        let version = http_get_json(addr, "/json/version").await;
        assert_eq!(version["Browser"], "Snowkite/0.1");
        let ws_url = version["webSocketDebuggerUrl"].as_str().unwrap();
        assert!(ws_url.starts_with("ws://127.0.0.1:"));

        // 2. Connect with a real WebSocket client and run a full CDP flow
        let (mut ws, _) = tokio_tungstenite::connect_async(ws_url).await.unwrap();

        let created = ws_call(&mut ws, 1, None, "Target.createTarget", json!({})).await;
        let target_id = created["result"]["targetId"].as_str().unwrap().to_string();

        let attached = ws_call(
            &mut ws,
            2,
            None,
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
        )
        .await;
        let session_id = attached["result"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string();

        let nav = ws_call(
            &mut ws,
            3,
            Some(&session_id),
            "Page.navigate",
            json!({ "url": "https://ws-e2e.test/" }),
        )
        .await;
        assert!(nav.get("error").is_none());

        let eval = ws_call(
            &mut ws,
            4,
            Some(&session_id),
            "Runtime.evaluate",
            json!({
                "expression": "document.title + ':' + document.querySelector('h1').textContent",
                "returnByValue": true,
            }),
        )
        .await;
        assert_eq!(eval["result"]["result"]["value"], "WS E2E:Hello CDP");

        let _ = ws.close(None).await;
        let _ = shutdown_tx.send(());
        server_task.await.unwrap();
    }
}
