//! Optional `tokio-tungstenite` WebSocket + HTTP `/json/version` discovery server
//! exposing [`CdpConnection`] to external clients such as Playwright and Puppeteer.

use std::future::Future;
use std::io;
use std::marker::PhantomData;
use std::net::SocketAddr;
use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use snowkite_io::{Clock, HttpTransport};
use snowkite_state::StateProvider;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;

use crate::connection::CdpConnection;

const BROWSER_WS_PATH: &str = "/devtools/browser/snowkite";

#[derive(Debug, Serialize)]
struct DiscoveryVersion<'a> {
    #[serde(rename = "Browser")]
    browser: &'static str,
    #[serde(rename = "Protocol-Version")]
    protocol_version: &'static str,
    #[serde(rename = "User-Agent")]
    user_agent: &'static str,
    #[serde(rename = "V8-Version")]
    v8_version: &'static str,
    #[serde(rename = "webSocketDebuggerUrl")]
    web_socket_debugger_url: &'a str,
}

type ConnectionFactoryMarker<S, T, C> = PhantomData<fn() -> CdpConnection<S, T, C>>;

/// CDP WebSocket + HTTP discovery server.
///
/// Each accepted WebSocket connection runs its own [`CdpConnection`] on a
/// dedicated OS thread with a single-threaded Tokio runtime, keeping `!Send`
/// V8 `OwnedIsolate` handles strictly thread-local with zero `unsafe`.
pub struct CdpServer<F, S: StateProvider, T: HttpTransport, C: Clock> {
    listener: TcpListener,
    local_addr: SocketAddr,
    make_connection: Arc<F>,
    _marker: ConnectionFactoryMarker<S, T, C>,
}

impl<F, S, T, C> CdpServer<F, S, T, C>
where
    F: Fn() -> CdpConnection<S, T, C> + Send + Sync + 'static,
    S: StateProvider + 'static,
    T: HttpTransport + 'static,
    C: Clock + 'static,
{
    /// Bind a new CDP server to `addr` (pass `"127.0.0.1:0"` for an ephemeral port).
    pub async fn bind(
        addr: impl tokio::net::ToSocketAddrs,
        make_connection: F,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        let local_addr = listener.local_addr()?;
        Ok(Self {
            listener,
            local_addr,
            make_connection: Arc::new(make_connection),
            _marker: PhantomData,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn http_url(&self) -> String {
        format!("http://{}", self.local_addr)
    }

    pub fn ws_url(&self) -> String {
        format!("ws://{}{BROWSER_WS_PATH}", self.local_addr)
    }

    /// Accept incoming HTTP discovery and WebSocket connections indefinitely.
    pub async fn serve(self) -> io::Result<()> {
        self.serve_until(std::future::pending()).await
    }

    /// Accept incoming connections until `shutdown` resolves.
    pub async fn serve_until(self, shutdown: impl Future<Output = ()>) -> io::Result<()> {
        let ws_url = self.ws_url();
        tokio::pin!(shutdown);

        loop {
            tokio::select! {
                _ = &mut shutdown => return Ok(()),
                accepted = self.listener.accept() => {
                    let (stream, _peer) = accepted?;
                    let ws_url = ws_url.clone();
                    let factory = Arc::clone(&self.make_connection);
                    tokio::spawn(async move {
                        let _ = handle_tcp_stream(stream, &ws_url, factory).await;
                    });
                }
            }
        }
    }
}

async fn handle_tcp_stream<F, S, T, C>(
    mut stream: TcpStream,
    ws_url: &str,
    factory: Arc<F>,
) -> io::Result<()>
where
    F: Fn() -> CdpConnection<S, T, C> + Send + Sync + 'static,
    S: StateProvider + 'static,
    T: HttpTransport + 'static,
    C: Clock + 'static,
{
    let mut peek_buf = [0u8; 4096];
    let n = stream.peek(&mut peek_buf).await?;
    if n == 0 {
        return Ok(());
    }
    let head = String::from_utf8_lossy(&peek_buf[..n]);

    if is_websocket_upgrade(&head) {
        let std_stream = stream.into_std()?;
        std_stream.set_nonblocking(true)?;
        std::thread::spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            rt.block_on(async move {
                let Ok(stream) = TcpStream::from_std(std_stream) else {
                    return;
                };
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                let mut cdp = factory();
                while let Some(Ok(msg)) = ws.next().await {
                    match msg {
                        Message::Text(text) => {
                            let outgoing = cdp.handle_raw(&text).await;
                            for frame in outgoing {
                                if ws
                                    .send(Message::Text(frame.to_json_string().into()))
                                    .await
                                    .is_err()
                                {
                                    return;
                                }
                            }
                        }
                        Message::Ping(payload) => {
                            if ws.send(Message::Pong(payload)).await.is_err() {
                                return;
                            }
                        }
                        Message::Close(_) => {
                            let _ = ws.close(None).await;
                            return;
                        }
                        _ => {}
                    }
                }
            });
        });
        return Ok(());
    }

    // Consume HTTP request headers before writing the discovery response.
    let mut req_buf = vec![0u8; n];
    stream.read_exact(&mut req_buf).await?;

    let path = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/");

    let (status_line, body) = match path {
        "/json/version" => {
            let payload = DiscoveryVersion {
                browser: "Snowkite/0.1",
                protocol_version: "1.3",
                user_agent: "Snowkite/0.1",
                v8_version: "V8",
                web_socket_debugger_url: ws_url,
            };
            (
                "HTTP/1.1 200 OK",
                serde_json::to_string(&payload).expect("discovery JSON serialization"),
            )
        }
        "/json/list" | "/json" => ("HTTP/1.1 200 OK", "[]".to_string()),
        _ => ("HTTP/1.1 404 Not Found", "{}".to_string()),
    };

    let response = format!(
        "{status_line}\r\nContent-Type: application/json; charset=UTF-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

fn is_websocket_upgrade(http_head: &str) -> bool {
    http_head.lines().any(|line| {
        line.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("upgrade") && v.trim().eq_ignore_ascii_case("websocket")
        })
    })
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
        ws.send(Message::Text(req.to_string().into()))
            .await
            .unwrap();

        loop {
            let msg = ws.next().await.unwrap().unwrap();
            if let Message::Text(text) = msg {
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
