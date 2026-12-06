//! Async page event loop driving Rust's `TimerQueue` and outbound JS `fetch()`
//! requests concurrently over `tokio` + `reqwest` + [`StateProvider`].

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use futures_util::stream::{FuturesUnordered, StreamExt};
use reqwest::header::{HeaderName, HeaderValue, COOKIE, LOCATION, SET_COOKIE};
use reqwest::{Method, StatusCode};
use snowkite_state::StateProvider;
use snowkite_v8::{FetchRequest, FetchResponse};
use tokio::time::Instant;
use url::Url;

use crate::browser::{Browser, MAX_REDIRECT_HOPS};
use crate::cookies::{apply_set_cookie_header, cookie_header_for_url};
use crate::error::RuntimeResult;
use crate::page::Page;

const DEFAULT_MAX_TURNS: usize = 10_000;

/// Configuration for [`run_until_idle`].
#[derive(Debug, Clone, Copy)]
pub struct EventLoopOptions {
    /// Maximum total macrotask turns (timer callbacks + settled `fetch()` calls)
    /// before exiting early to guard against runaway intervals or fetch loops.
    pub max_turns: usize,
    /// Optional wall-clock deadline for the entire `run_until_idle` call.
    pub timeout: Option<Duration>,
}

impl Default for EventLoopOptions {
    fn default() -> Self {
        Self {
            max_turns: DEFAULT_MAX_TURNS,
            timeout: None,
        }
    }
}

/// Summary returned by [`run_until_idle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventLoopReport {
    pub timers_fired: usize,
    pub fetches_settled: usize,
    /// `true` when no pending timers or in-flight `fetch()` requests remain.
    pub idle: bool,
}

/// Single HTTP hop request handed to the transport layer.
#[derive(Debug, Clone)]
pub(crate) struct FetchHopRequest {
    pub url: Url,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub cookie_header: Option<String>,
}

/// Single HTTP hop response returned from the transport layer.
#[derive(Debug, Clone)]
pub(crate) struct FetchHopResponse {
    pub status: StatusCode,
    pub headers: Vec<(String, String)>,
    pub set_cookies: Vec<String>,
    pub location: Option<String>,
    pub body: Vec<u8>,
}

struct InFlightState {
    id: u32,
    url: Url,
    method: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    hops: usize,
}

struct HopOutcome {
    state: InFlightState,
    result: Result<FetchHopResponse, String>,
}

type HopFuture<'a> = Pin<Box<dyn Future<Output = HopOutcome> + 'a>>;

/// Drive `page`'s `TimerQueue` and queued JS `fetch()` requests concurrently
/// until no pending timers or in-flight requests remain (or `options` limits
/// are reached).
pub async fn run_until_idle<S: StateProvider>(
    browser: &mut Browser<S>,
    page: &mut Page,
    options: EventLoopOptions,
) -> RuntimeResult<EventLoopReport> {
    let client = browser.client().clone();
    run_until_idle_with(browser.state_mut(), page, options, move |req| {
        let client = client.clone();
        async move { send_fetch_hop(&client, req).await }
    })
    .await
}

/// Core event loop parameterized by a single-hop async transport `send_hop`
/// for deterministic zero-I/O testing.
pub(crate) async fn run_until_idle_with<S, F, Fut>(
    state: &mut S,
    page: &mut Page,
    options: EventLoopOptions,
    mut send_hop: F,
) -> RuntimeResult<EventLoopReport>
where
    S: StateProvider,
    F: FnMut(FetchHopRequest) -> Fut,
    Fut: Future<Output = Result<FetchHopResponse, String>> + 'static,
{
    let mut in_flight: FuturesUnordered<HopFuture<'static>> = FuturesUnordered::new();
    let mut timers_fired = 0usize;
    let mut fetches_settled = 0usize;
    let mut total_turns = 0usize;
    let deadline = options.timeout.map(|d| Instant::now() + d);

    loop {
        // 1. Drain any newly queued JS `fetch()` requests and launch their first hop.
        drain_and_launch_fetches(
            state,
            page,
            &mut in_flight,
            &mut send_hop,
            &mut fetches_settled,
            &mut total_turns,
        )?;

        if total_turns >= options.max_turns {
            return Ok(EventLoopReport {
                timers_fired,
                fetches_settled,
                idle: false,
            });
        }
        if let Some(dl) = deadline {
            if Instant::now() >= dl {
                return Ok(EventLoopReport {
                    timers_fired,
                    fetches_settled,
                    idle: false,
                });
            }
        }

        let next_delay = page.next_timer_delay();
        if in_flight.is_empty() && next_delay.is_none() {
            return Ok(EventLoopReport {
                timers_fired,
                fetches_settled,
                idle: true,
            });
        }

        // 2. Fire immediately-due timers without going through a zero-duration sleep.
        if next_delay == Some(Duration::ZERO) {
            let remaining = options.max_turns.saturating_sub(total_turns);
            let fired = page.advance_timers_with_limit(Duration::ZERO, remaining)?;
            timers_fired += fired;
            total_turns += fired;
            page.sync_state(state)?;
            continue;
        }

        // 3. Concurrently wait for the next in-flight fetch hop, next timer, or deadline.
        let wait_started = Instant::now();
        let sleep_delay = next_delay.unwrap_or(Duration::ZERO);
        let has_timer = next_delay.is_some();
        let has_fetches = !in_flight.is_empty();
        let deadline_instant = deadline.unwrap_or(wait_started);
        let has_deadline = deadline.is_some();

        tokio::select! {
            Some(outcome) = in_flight.next(), if has_fetches => {
                handle_hop_outcome(
                    state,
                    page,
                    outcome,
                    &mut in_flight,
                    &mut send_hop,
                    &mut fetches_settled,
                    &mut total_turns,
                )?;

                // Advance virtual timer clock by real wall time elapsed during the wait.
                let elapsed = wait_started.elapsed();
                if elapsed > Duration::ZERO
                    && page.next_timer_delay().is_some()
                    && total_turns < options.max_turns
                {
                    let remaining = options.max_turns.saturating_sub(total_turns);
                    let fired = page.advance_timers_with_limit(elapsed, remaining)?;
                    timers_fired += fired;
                    total_turns += fired;
                    if fired > 0 {
                        page.sync_state(state)?;
                    }
                }
            }
            () = tokio::time::sleep(sleep_delay), if has_timer => {
                let remaining = options.max_turns.saturating_sub(total_turns);
                let fired = page.advance_timers_with_limit(sleep_delay, remaining)?;
                timers_fired += fired;
                total_turns += fired;
                page.sync_state(state)?;
            }
            () = tokio::time::sleep_until(deadline_instant), if has_deadline => {
                return Ok(EventLoopReport {
                    timers_fired,
                    fetches_settled,
                    idle: false,
                });
            }
        }
    }
}

fn drain_and_launch_fetches<S, F, Fut>(
    state: &mut S,
    page: &mut Page,
    in_flight: &mut FuturesUnordered<HopFuture<'static>>,
    send_hop: &mut F,
    fetches_settled: &mut usize,
    total_turns: &mut usize,
) -> RuntimeResult<()>
where
    S: StateProvider,
    F: FnMut(FetchHopRequest) -> Fut,
    Fut: Future<Output = Result<FetchHopResponse, String>> + 'static,
{
    if !page.runtime_mut().has_pending_fetches() {
        return Ok(());
    }
    // Flush any `document.cookie` writes before reading outgoing cookies.
    page.sync_state(state)?;

    let requests: Vec<FetchRequest> = page.runtime_mut().drain_fetch_requests();
    for req in requests {
        let Ok(url) = Url::parse(&req.url) else {
            page.runtime_mut()
                .reject_fetch(req.id, &format!("invalid fetch URL: {}", req.url))?;
            *fetches_settled += 1;
            *total_turns += 1;
            continue;
        };

        let cookie_header = cookie_header_for_url(state.cookies(), &url)?;
        let hop_req = FetchHopRequest {
            url: url.clone(),
            method: req.method.clone(),
            headers: req.headers.clone(),
            body: req.body.clone(),
            cookie_header,
        };
        let flight_state = InFlightState {
            id: req.id,
            url,
            method: req.method,
            headers: req.headers,
            body: req.body,
            hops: 0,
        };
        let fut = send_hop(hop_req);
        in_flight.push(Box::pin(async move {
            HopOutcome {
                state: flight_state,
                result: fut.await,
            }
        }));
    }
    Ok(())
}

fn handle_hop_outcome<S, F, Fut>(
    state: &mut S,
    page: &mut Page,
    outcome: HopOutcome,
    in_flight: &mut FuturesUnordered<HopFuture<'static>>,
    send_hop: &mut F,
    fetches_settled: &mut usize,
    total_turns: &mut usize,
) -> RuntimeResult<()>
where
    S: StateProvider,
    F: FnMut(FetchHopRequest) -> Fut,
    Fut: Future<Output = Result<FetchHopResponse, String>> + 'static,
{
    let mut flight = outcome.state;
    let resp = match outcome.result {
        Ok(resp) => resp,
        Err(err) => {
            page.runtime_mut().reject_fetch(flight.id, &err)?;
            page.sync_state(state)?;
            *fetches_settled += 1;
            *total_turns += 1;
            return Ok(());
        }
    };

    // Apply every `Set-Cookie` header on this hop immediately and keep `document.cookie` in sync.
    if !resp.set_cookies.is_empty() {
        for raw_cookie in &resp.set_cookies {
            apply_set_cookie_header(state.cookies_mut(), raw_cookie, &flight.url)?;
        }
        page.refresh_cookie_string(state)?;
    }

    // Follow HTTP redirects per WHATWG Fetch.
    if is_redirect_status(resp.status) {
        if let Some(loc) = resp.location.as_deref() {
            if flight.hops >= MAX_REDIRECT_HOPS {
                page.runtime_mut()
                    .reject_fetch(flight.id, "too many redirects")?;
                page.sync_state(state)?;
                *fetches_settled += 1;
                *total_turns += 1;
                return Ok(());
            }

            let next_url = match flight.url.join(loc) {
                Ok(u) => u,
                Err(err) => {
                    page.runtime_mut()
                        .reject_fetch(flight.id, &format!("invalid redirect location: {err}"))?;
                    page.sync_state(state)?;
                    *fetches_settled += 1;
                    *total_turns += 1;
                    return Ok(());
                }
            };

            let rewrite_to_get = (resp.status == StatusCode::SEE_OTHER
                && flight.method != "GET"
                && flight.method != "HEAD")
                || (matches!(
                    resp.status,
                    StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND
                ) && flight.method == "POST");

            if rewrite_to_get {
                flight.method = "GET".into();
                flight.body = None;
                flight.headers.retain(|(k, _)| {
                    !k.eq_ignore_ascii_case("content-type")
                        && !k.eq_ignore_ascii_case("content-length")
                });
            }

            if next_url.origin() != flight.url.origin() {
                flight
                    .headers
                    .retain(|(k, _)| !k.eq_ignore_ascii_case("authorization"));
            }

            flight.url = next_url;
            flight.hops += 1;

            let cookie_header = cookie_header_for_url(state.cookies(), &flight.url)?;
            let hop_req = FetchHopRequest {
                url: flight.url.clone(),
                method: flight.method.clone(),
                headers: flight.headers.clone(),
                body: flight.body.clone(),
                cookie_header,
            };
            let fut = send_hop(hop_req);
            in_flight.push(Box::pin(async move {
                HopOutcome {
                    state: flight,
                    result: fut.await,
                }
            }));
            return Ok(());
        }
    }

    let fetch_response = FetchResponse {
        status: resp.status.as_u16(),
        status_text: resp.status.canonical_reason().unwrap_or("").to_string(),
        url: flight.url.to_string(),
        headers: resp.headers,
        body: resp.body,
    };
    page.runtime_mut()
        .resolve_fetch(flight.id, fetch_response)?;
    page.sync_state(state)?;
    *fetches_settled += 1;
    *total_turns += 1;
    Ok(())
}

fn is_redirect_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    )
}

async fn send_fetch_hop(
    client: &reqwest::Client,
    req: FetchHopRequest,
) -> Result<FetchHopResponse, String> {
    let method = Method::from_bytes(req.method.as_bytes())
        .map_err(|e| format!("invalid HTTP method `{}`: {e}", req.method))?;
    let mut builder = client.request(method, req.url);

    for (name, value) in &req.headers {
        // `Cookie` is a Fetch forbidden header; attach only the authoritative jar header.
        if name.eq_ignore_ascii_case("cookie") {
            continue;
        }
        if let (Ok(hn), Ok(hv)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            builder = builder.header(hn, hv);
        }
    }
    if let Some(cookie_hdr) = req.cookie_header {
        builder = builder.header(COOKIE, cookie_hdr);
    }
    if let Some(body) = req.body {
        builder = builder.body(body);
    }

    let resp = builder.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let location = resp
        .headers()
        .get(LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let set_cookies = resp
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::to_owned))
        .collect();
    // Per WHATWG Fetch, `Set-Cookie` is a forbidden response-header name and must not
    // be exposed via `Response.headers`.
    let headers = resp
        .headers()
        .iter()
        .filter(|(name, _)| *name != SET_COOKIE)
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|v| (name.as_str().to_string(), v.to_string()))
        })
        .collect();
    let body = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();

    Ok(FetchHopResponse {
        status,
        headers,
        set_cookies,
        location,
        body,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use snowkite_state_std::MemoryStateProvider;

    use super::*;

    #[tokio::test]
    async fn event_loop_runs_concurrent_fetches_and_timers_to_idle() {
        let mut state = MemoryStateProvider::new();
        let url = Url::parse("https://app.test/index.html").unwrap();
        let mut page = Page::load_with_state(url, "<html><body></body></html>", &state).unwrap();

        page.eval_to_string(
            r#"
            globalThis.trace = [];
            Promise.all([
                fetch("/slow").then(r => r.text()).then(t => { trace.push("slow:" + t); return t; }),
                fetch("/fast").then(r => r.text()).then(t => { trace.push("fast:" + t); return t; }),
            ]).then((vals) => {
                trace.push("all:" + vals.join("+"));
                setTimeout(() => {
                    fetch("/chained").then(r => r.text()).then(t => {
                        trace.push("chained:" + t);
                    });
                }, 5);
            });
            setTimeout(() => trace.push("t0"), 0);
            "#,
        )
        .unwrap();

        let report = run_until_idle_with(
            &mut state,
            &mut page,
            EventLoopOptions::default(),
            |req| async move {
                match req.url.path() {
                    "/slow" => {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                        Ok(FetchHopResponse {
                            status: StatusCode::OK,
                            headers: vec![("content-type".into(), "text/plain".into())],
                            set_cookies: vec![],
                            location: None,
                            body: b"S".to_vec(),
                        })
                    }
                    "/fast" => {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                        Ok(FetchHopResponse {
                            status: StatusCode::OK,
                            headers: vec![("content-type".into(), "text/plain".into())],
                            set_cookies: vec![],
                            location: None,
                            body: b"F".to_vec(),
                        })
                    }
                    "/chained" => Ok(FetchHopResponse {
                        status: StatusCode::OK,
                        headers: vec![],
                        set_cookies: vec![],
                        location: None,
                        body: b"C".to_vec(),
                    }),
                    other => Err(format!("unexpected path: {other}")),
                }
            },
        )
        .await
        .unwrap();

        assert_eq!(
            report,
            EventLoopReport {
                timers_fired: 2,
                fetches_settled: 3,
                idle: true,
            }
        );
        // `t0` fires immediately, `/fast` resolves before `/slow` (proving concurrency),
        // then `Promise.all` schedules a 5ms timer that fires `/chained`.
        assert_eq!(
            page.eval_to_string("trace.join('|')").unwrap(),
            "t0|fast:F|slow:S|all:S+F|chained:C"
        );
    }

    #[tokio::test]
    async fn event_loop_follows_redirects_and_syncs_cookies_across_fetches() {
        let mut state = MemoryStateProvider::new();
        let url = Url::parse("https://auth.test/").unwrap();
        let mut page = Page::load_with_state(url, "<html><body></body></html>", &state).unwrap();

        struct SeenHop {
            method: String,
            path: String,
            cookie: Option<String>,
            body: Option<Vec<u8>>,
        }
        let seen_requests: Arc<Mutex<Vec<SeenHop>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen_requests);

        page.eval_to_string(
            r#"
            globalThis.summary = "";
            fetch("/login", { method: "POST", body: "user=alice" })
                .then(async (res) => {
                    const body = await res.text();
                    const exposedSetCookie = res.headers.get("set-cookie");
                    summary = [
                        res.status,
                        res.url,
                        body,
                        exposedSetCookie === null,
                        document.cookie,
                    ].join("|");
                });
            "#,
        )
        .unwrap();

        let report = run_until_idle_with(
            &mut state,
            &mut page,
            EventLoopOptions::default(),
            move |req| {
                let seen = Arc::clone(&seen_clone);
                async move {
                    seen.lock().unwrap().push(SeenHop {
                        method: req.method.clone(),
                        path: req.url.path().to_string(),
                        cookie: req.cookie_header.clone(),
                        body: req.body.clone(),
                    });
                    match req.url.path() {
                        "/login" => Ok(FetchHopResponse {
                            status: StatusCode::FOUND,
                            headers: vec![],
                            set_cookies: vec![
                                "sid=secret; Path=/; HttpOnly".into(),
                                "theme=dark; Path=/".into(),
                            ],
                            location: Some("/dashboard".into()),
                            body: vec![],
                        }),
                        "/dashboard" => Ok(FetchHopResponse {
                            status: StatusCode::OK,
                            headers: vec![("content-type".into(), "text/plain".into())],
                            set_cookies: vec![],
                            location: None,
                            body: b"welcome".to_vec(),
                        }),
                        other => Err(format!("unexpected path: {other}")),
                    }
                }
            },
        )
        .await
        .unwrap();

        assert!(report.idle);
        assert_eq!(report.fetches_settled, 1);

        let hops = seen_requests.lock().unwrap();
        assert_eq!(hops.len(), 2);
        // Hop 1: POST /login with body
        assert_eq!(hops[0].method, "POST");
        assert_eq!(hops[0].path, "/login");
        assert_eq!(hops[0].body.as_deref(), Some(&b"user=alice"[..]));
        // Hop 2: 302 rewrites POST -> GET, drops body, attaches both cookies (including HttpOnly)
        assert_eq!(hops[1].method, "GET");
        assert_eq!(hops[1].path, "/dashboard");
        assert_eq!(hops[1].body, None);
        let hop2_cookies = hops[1].cookie.as_deref().unwrap_or("");
        assert!(hop2_cookies.contains("sid=secret"));
        assert!(hop2_cookies.contains("theme=dark"));

        // `document.cookie` sees `theme=dark` (not HttpOnly `sid`) and `res.headers` hides `Set-Cookie`.
        assert_eq!(
            page.eval_to_string("summary").unwrap(),
            "200|https://auth.test/dashboard|welcome|true|theme=dark"
        );
    }

    #[tokio::test]
    async fn event_loop_rejects_failed_fetch_and_respects_max_turns_on_interval() {
        let mut state = MemoryStateProvider::new();
        let url = Url::parse("https://err.test/").unwrap();
        let mut page = Page::load_with_state(url, "<html><body></body></html>", &state).unwrap();

        page.eval_to_string(
            r#"
            globalThis.errMsg = "";
            globalThis.ticks = 0;
            fetch("/boom").catch((e) => { errMsg = e.name + ":" + e.message; });
            setInterval(() => { ticks += 1; }, 1);
            "#,
        )
        .unwrap();

        let report = run_until_idle_with(
            &mut state,
            &mut page,
            EventLoopOptions {
                max_turns: 4,
                timeout: None,
            },
            |_req| async { Err("connection refused".into()) },
        )
        .await
        .unwrap();

        assert!(!report.idle);
        assert_eq!(report.fetches_settled, 1);
        assert_eq!(report.timers_fired, 3);
        assert_eq!(
            page.eval_to_string("errMsg + '|' + ticks").unwrap(),
            "TypeError:connection refused|3"
        );
    }
}
