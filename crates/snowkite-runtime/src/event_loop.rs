//! Runtime-agnostic async page event loop driving Rust's `TimerQueue` and
//! outbound JS `fetch()` requests concurrently over [`HttpTransport`], [`Clock`],
//! and [`StateProvider`].

use std::future::Future;
use std::pin::{pin, Pin};
use std::time::Duration;

use futures_util::future::{select, Either};
use futures_util::stream::{FuturesUnordered, StreamExt};
use snowkite_io::{Clock, HttpError, HttpRequest, HttpResponse, HttpTransport};
use snowkite_state::StateProvider;
use snowkite_v8::{FetchRequest, FetchResponse};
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
    /// Optional deadline measured via [`Clock::now_ms`] for the entire `run_until_idle` call.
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
    result: Result<HttpResponse, HttpError>,
}

type HopFuture<'a> = Pin<Box<dyn Future<Output = HopOutcome> + 'a>>;

/// Drive `page`'s `TimerQueue` and queued JS `fetch()` requests concurrently
/// until no pending timers or in-flight requests remain (or `options` limits
/// are reached).
pub async fn run_until_idle<S, T, C>(
    browser: &mut Browser<S, T>,
    clock: &C,
    page: &mut Page,
    options: EventLoopOptions,
) -> RuntimeResult<EventLoopReport>
where
    S: StateProvider,
    T: HttpTransport,
    C: Clock,
{
    let (state, transport) = browser.split_mut();
    run_until_idle_parts(state, transport, clock, page, options).await
}

/// Lower-level variant of [`run_until_idle`] taking borrowed `state`, `transport`,
/// and `clock` directly.
pub async fn run_until_idle_parts<S, T, C>(
    state: &mut S,
    transport: &T,
    clock: &C,
    page: &mut Page,
    options: EventLoopOptions,
) -> RuntimeResult<EventLoopReport>
where
    S: StateProvider,
    T: HttpTransport,
    C: Clock,
{
    let mut in_flight: FuturesUnordered<HopFuture<'_>> = FuturesUnordered::new();
    let mut timers_fired = 0usize;
    let mut fetches_settled = 0usize;
    let mut total_turns = 0usize;
    let deadline_ms = options.timeout.map(|d| {
        let dur_ms = u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
        clock.now_ms().saturating_add(dur_ms)
    });

    loop {
        // 1. Drain any newly queued JS `fetch()` requests and launch their first hop.
        drain_and_launch_fetches(
            state,
            transport,
            page,
            &mut in_flight,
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
        if let Some(dl) = deadline_ms {
            if clock.now_ms() >= dl {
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

        // 3. Determine the next sleep target (earliest of next timer and optional deadline).
        let now_ms = clock.now_ms();
        let deadline_remaining =
            deadline_ms.map(|dl| Duration::from_millis(dl.saturating_sub(now_ms)));
        let (sleep_target, sleep_is_deadline) = match (next_delay, deadline_remaining) {
            (Some(t), Some(dl)) if dl < t => (Some(dl), true),
            (Some(t), _) => (Some(t), false),
            (None, Some(dl)) => (Some(dl), true),
            (None, None) => (None, false),
        };

        // 4. Concurrently wait for the next in-flight fetch hop or sleep target.
        let wait_started_ms = clock.now_ms();
        match (!in_flight.is_empty(), sleep_target) {
            (true, None) => {
                if let Some(outcome) = in_flight.next().await {
                    handle_hop_outcome(
                        state,
                        transport,
                        page,
                        outcome,
                        &mut in_flight,
                        &mut fetches_settled,
                        &mut total_turns,
                    )?;
                }
            }
            (false, Some(dur)) => {
                clock.sleep(dur).await;
                if sleep_is_deadline {
                    return Ok(EventLoopReport {
                        timers_fired,
                        fetches_settled,
                        idle: false,
                    });
                }
                let remaining = options.max_turns.saturating_sub(total_turns);
                let fired = page.advance_timers_with_limit(dur, remaining)?;
                timers_fired += fired;
                total_turns += fired;
                page.sync_state(state)?;
            }
            (true, Some(dur)) => {
                let sleep_fut = pin!(clock.sleep(dur));
                match select(in_flight.next(), sleep_fut).await {
                    Either::Left((Some(outcome), _)) => {
                        handle_hop_outcome(
                            state,
                            transport,
                            page,
                            outcome,
                            &mut in_flight,
                            &mut fetches_settled,
                            &mut total_turns,
                        )?;

                        let elapsed_ms = clock.now_ms().saturating_sub(wait_started_ms);
                        if elapsed_ms > 0
                            && page.next_timer_delay().is_some()
                            && total_turns < options.max_turns
                        {
                            let remaining = options.max_turns.saturating_sub(total_turns);
                            let fired = page.advance_timers_with_limit(
                                Duration::from_millis(elapsed_ms),
                                remaining,
                            )?;
                            timers_fired += fired;
                            total_turns += fired;
                            if fired > 0 {
                                page.sync_state(state)?;
                            }
                        }
                    }
                    Either::Left((None, _)) => {}
                    Either::Right(((), _)) => {
                        if sleep_is_deadline {
                            return Ok(EventLoopReport {
                                timers_fired,
                                fetches_settled,
                                idle: false,
                            });
                        }
                        let remaining = options.max_turns.saturating_sub(total_turns);
                        let fired = page.advance_timers_with_limit(dur, remaining)?;
                        timers_fired += fired;
                        total_turns += fired;
                        page.sync_state(state)?;
                    }
                }
            }
            (false, None) => unreachable!("checked above"),
        }
    }
}

fn drain_and_launch_fetches<'a, S, T>(
    state: &mut S,
    transport: &'a T,
    page: &mut Page,
    in_flight: &mut FuturesUnordered<HopFuture<'a>>,
    fetches_settled: &mut usize,
    total_turns: &mut usize,
) -> RuntimeResult<()>
where
    S: StateProvider,
    T: HttpTransport,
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
        let hop_req = HttpRequest {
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
        let fut = transport.send(hop_req);
        in_flight.push(Box::pin(async move {
            HopOutcome {
                state: flight_state,
                result: fut.await,
            }
        }));
    }
    Ok(())
}

fn handle_hop_outcome<'a, S, T>(
    state: &mut S,
    transport: &'a T,
    page: &mut Page,
    outcome: HopOutcome,
    in_flight: &mut FuturesUnordered<HopFuture<'a>>,
    fetches_settled: &mut usize,
    total_turns: &mut usize,
) -> RuntimeResult<()>
where
    S: StateProvider,
    T: HttpTransport,
{
    let mut flight = outcome.state;
    let resp = match outcome.result {
        Ok(resp) => resp,
        Err(err) => {
            page.runtime_mut().reject_fetch(flight.id, err.message())?;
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
    if resp.is_redirect() {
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

            let rewrite_to_get =
                (resp.status == 303 && flight.method != "GET" && flight.method != "HEAD")
                    || (matches!(resp.status, 301 | 302) && flight.method == "POST");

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
            let hop_req = HttpRequest {
                url: flight.url.clone(),
                method: flight.method.clone(),
                headers: flight.headers.clone(),
                body: flight.body.clone(),
                cookie_header,
            };
            let fut = transport.send(hop_req);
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
        status: resp.status,
        status_text: resp.status_text,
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

#[cfg(test)]
mod tests {
    use std::future::{ready, Ready};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    use snowkite_io_std::TokioClock;
    use snowkite_state_std::MemoryStateProvider;

    use super::*;

    struct AsyncMockTransport<F>(F);

    impl<F, Fut> HttpTransport for AsyncMockTransport<F>
    where
        F: Fn(HttpRequest) -> Fut,
        Fut: Future<Output = Result<HttpResponse, HttpError>> + 'static,
    {
        type Future<'a>
            = Pin<Box<dyn Future<Output = Result<HttpResponse, HttpError>> + 'a>>
        where
            Self: 'a;

        fn send(&self, request: HttpRequest) -> Self::Future<'_> {
            Box::pin((self.0)(request))
        }
    }

    /// Zero-latency virtual clock proving `snowkite-runtime` is completely decoupled
    /// from `tokio::time` and can fast-forward long timers instantaneously.
    #[derive(Default)]
    struct VirtualClock {
        now: AtomicU64,
    }

    impl Clock for VirtualClock {
        type Sleep<'a> = Ready<()>;

        fn now_ms(&self) -> u64 {
            self.now.load(Ordering::Relaxed)
        }

        fn sleep(&self, duration: Duration) -> Self::Sleep<'_> {
            let delta = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
            self.now.fetch_add(delta, Ordering::Relaxed);
            ready(())
        }
    }

    #[tokio::test]
    async fn event_loop_runs_concurrent_fetches_and_timers_to_idle() {
        let transport = AsyncMockTransport(|req: HttpRequest| async move {
            match req.url.path() {
                "/slow" => {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    Ok(HttpResponse {
                        status: 200,
                        status_text: "OK".into(),
                        headers: vec![("content-type".into(), "text/plain".into())],
                        set_cookies: vec![],
                        location: None,
                        body: b"S".to_vec(),
                    })
                }
                "/fast" => {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    Ok(HttpResponse {
                        status: 200,
                        status_text: "OK".into(),
                        headers: vec![("content-type".into(), "text/plain".into())],
                        set_cookies: vec![],
                        location: None,
                        body: b"F".to_vec(),
                    })
                }
                "/chained" => Ok(HttpResponse {
                    status: 200,
                    status_text: "OK".into(),
                    headers: vec![],
                    set_cookies: vec![],
                    location: None,
                    body: b"C".to_vec(),
                }),
                other => Err(HttpError::new(format!("unexpected path: {other}"))),
            }
        });

        let mut browser = Browser::new(MemoryStateProvider::new(), transport);
        let clock = TokioClock::new();
        let url = Url::parse("https://app.test/index.html").unwrap();
        let mut page =
            Page::load_with_state(url, "<html><body></body></html>", browser.state()).unwrap();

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

        let report = run_until_idle(&mut browser, &clock, &mut page, EventLoopOptions::default())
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
        assert_eq!(
            page.eval_to_string("trace.join('|')").unwrap(),
            "t0|fast:F|slow:S|all:S+F|chained:C"
        );
    }

    #[tokio::test]
    async fn event_loop_follows_redirects_and_syncs_cookies_across_fetches() {
        struct SeenHop {
            method: String,
            path: String,
            cookie: Option<String>,
            body: Option<Vec<u8>>,
        }
        let seen_requests: Arc<Mutex<Vec<SeenHop>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen_requests);

        let transport = AsyncMockTransport(move |req: HttpRequest| {
            let seen = Arc::clone(&seen_clone);
            async move {
                seen.lock().unwrap().push(SeenHop {
                    method: req.method.clone(),
                    path: req.url.path().to_string(),
                    cookie: req.cookie_header.clone(),
                    body: req.body.clone(),
                });
                match req.url.path() {
                    "/login" => Ok(HttpResponse {
                        status: 302,
                        status_text: "Found".into(),
                        headers: vec![],
                        set_cookies: vec![
                            "sid=secret; Path=/; HttpOnly".into(),
                            "theme=dark; Path=/".into(),
                        ],
                        location: Some("/dashboard".into()),
                        body: vec![],
                    }),
                    "/dashboard" => Ok(HttpResponse {
                        status: 200,
                        status_text: "OK".into(),
                        headers: vec![("content-type".into(), "text/plain".into())],
                        set_cookies: vec![],
                        location: None,
                        body: b"welcome".to_vec(),
                    }),
                    other => Err(HttpError::new(format!("unexpected path: {other}"))),
                }
            }
        });

        let mut browser = Browser::new(MemoryStateProvider::new(), transport);
        let clock = VirtualClock::default();
        let url = Url::parse("https://auth.test/").unwrap();
        let mut page =
            Page::load_with_state(url, "<html><body></body></html>", browser.state()).unwrap();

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

        let report = run_until_idle(&mut browser, &clock, &mut page, EventLoopOptions::default())
            .await
            .unwrap();

        assert!(report.idle);
        assert_eq!(report.fetches_settled, 1);

        let hops = seen_requests.lock().unwrap();
        assert_eq!(hops.len(), 2);
        assert_eq!(hops[0].method, "POST");
        assert_eq!(hops[0].path, "/login");
        assert_eq!(hops[0].body.as_deref(), Some(&b"user=alice"[..]));
        assert_eq!(hops[1].method, "GET");
        assert_eq!(hops[1].path, "/dashboard");
        assert_eq!(hops[1].body, None);
        let hop2_cookies = hops[1].cookie.as_deref().unwrap_or("");
        assert!(hop2_cookies.contains("sid=secret"));
        assert!(hop2_cookies.contains("theme=dark"));

        assert_eq!(
            page.eval_to_string("summary").unwrap(),
            "200|https://auth.test/dashboard|welcome|true|theme=dark"
        );
    }

    #[tokio::test]
    async fn event_loop_rejects_failed_fetch_and_fast_forwards_virtual_clock() {
        let transport = AsyncMockTransport(|_req: HttpRequest| async {
            Err(HttpError::new("connection refused"))
        });
        let mut browser = Browser::new(MemoryStateProvider::new(), transport);
        let clock = VirtualClock::default();
        let url = Url::parse("https://err.test/").unwrap();
        let mut page =
            Page::load_with_state(url, "<html><body></body></html>", browser.state()).unwrap();

        page.eval_to_string(
            r#"
            globalThis.errMsg = "";
            globalThis.ticks = 0;
            fetch("/boom").catch((e) => { errMsg = e.name + ":" + e.message; });
            setInterval(() => { ticks += 1; }, 60000);
            "#,
        )
        .unwrap();

        // 3 intervals of 60s each complete instantaneously with VirtualClock!
        let report = run_until_idle(
            &mut browser,
            &clock,
            &mut page,
            EventLoopOptions {
                max_turns: 4,
                timeout: None,
            },
        )
        .await
        .unwrap();

        assert!(!report.idle);
        assert_eq!(report.fetches_settled, 1);
        assert_eq!(report.timers_fired, 3);
        assert_eq!(clock.now_ms(), 180_000);
        assert_eq!(
            page.eval_to_string("errMsg + '|' + ticks").unwrap(),
            "TypeError:connection refused|3"
        );
    }
}
