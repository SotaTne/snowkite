//! Runtime-agnostic async page event loop driving Rust's `TimerQueue` and
//! outbound JS `fetch()` requests concurrently over [`HttpTransport`], [`Clock`],
//! and [`StateProvider`].

use std::future::Future;
use std::pin::{pin, Pin};
use std::time::Duration;

use futures_util::future::{select, Either};
use futures_util::stream::{FuturesUnordered, StreamExt};
use snowkite_io::{Clock, HttpError, HttpRequest, HttpResponse, HttpTransport, StatusCode};
use snowkite_state::StateProvider;
use snowkite_v8::FetchDestination;
use url::Url;

use crate::browser::{Browser, MAX_REDIRECT_HOPS};
use crate::cookies::{apply_set_cookie_header, cookie_header_for_url};
use crate::error::RuntimeResult;
use crate::execution::{Execution, TaskRuntime};
use crate::fetch::{FetchRequest, FetchResponse};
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

struct LoopCounters {
    timers_fired: usize,
    fetches_settled: usize,
    max_turns: usize,
}

impl LoopCounters {
    fn new(max_turns: usize) -> Self {
        Self {
            timers_fired: 0,
            fetches_settled: 0,
            max_turns,
        }
    }

    fn total_turns(&self) -> usize {
        self.timers_fired + self.fetches_settled
    }

    fn remaining_turns(&self) -> usize {
        self.max_turns.saturating_sub(self.total_turns())
    }

    fn exhausted(&self) -> bool {
        self.total_turns() >= self.max_turns
    }

    fn into_report(self, idle: bool) -> EventLoopReport {
        EventLoopReport {
            timers_fired: self.timers_fired,
            fetches_settled: self.fetches_settled,
            idle,
        }
    }

    fn advance_timers_and_sync<S: StateProvider>(
        &mut self,
        state: &mut S,
        env: &mut impl Environment,
        duration: Duration,
    ) -> RuntimeResult<()> {
        let fired = env
            .execution()
            .advance_timers_with_limit(duration, self.remaining_turns())?;
        self.timers_fired += fired;
        if fired > 0 {
            env.sync_state(state)?;
        }
        Ok(())
    }

    fn reject_fetch_and_sync<S: StateProvider>(
        &mut self,
        state: &mut S,
        env: &mut impl Environment,
        id: u32,
        message: &str,
    ) -> RuntimeResult<()> {
        env.execution().reject_fetch(id, message)?;
        env.sync_state(state)?;
        self.fetches_settled += 1;
        Ok(())
    }

    fn resolve_fetch_and_sync<S: StateProvider>(
        &mut self,
        state: &mut S,
        env: &mut impl Environment,
        id: u32,
        response: FetchResponse,
    ) -> RuntimeResult<()> {
        env.execution().resolve_fetch(id, response)?;
        env.sync_state(state)?;
        self.fetches_settled += 1;
        Ok(())
    }
}

struct InFlightState {
    destination: FetchDestination,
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
    run_until(browser, clock, page, options, |_| Ok(false)).await
}

/// Drive `page`'s `TimerQueue` and queued JS `fetch()` requests concurrently
/// until `should_stop(page)` returns `true`, the page becomes idle, or
/// `options` limits are reached.
///
/// # Design rationale
/// Pages with active `setInterval` heartbeats or background `fetch()` calls
/// never become idle, so [`run_until_idle`] cannot return early before
/// `options.timeout`. Condition-based early exit is required for future
/// browser/CDP features such as `Runtime.evaluate(awaitPromise: true)`,
/// `waitForFunction` / `waitForSelector`, and `load` / `DOMContentLoaded`
/// waits.
///
/// Currently this API is only used by the in-process WPT runner to exit as
/// soon as `testharness.js` records its completion result.
pub async fn run_until<S, T, C, F>(
    browser: &mut Browser<S, T>,
    clock: &C,
    page: &mut Page,
    options: EventLoopOptions,
    should_stop: F,
) -> RuntimeResult<EventLoopReport>
where
    S: StateProvider,
    T: HttpTransport,
    C: Clock,
    F: FnMut(&mut Page) -> RuntimeResult<bool>,
{
    let (state, transport) = browser.split_mut();
    run_until_parts(state, transport, clock, page, options, should_stop).await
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
    run_until_parts(state, transport, clock, page, options, |_| Ok(false)).await
}

/// Lower-level variant of [`run_until`] taking borrowed `state`, `transport`,
/// and `clock` directly.
pub async fn run_until_parts<S, T, C, F>(
    state: &mut S,
    transport: &T,
    clock: &C,
    page: &mut Page,
    options: EventLoopOptions,
    should_stop: F,
) -> RuntimeResult<EventLoopReport>
where
    S: StateProvider,
    T: HttpTransport,
    C: Clock,
    F: FnMut(&mut Page) -> RuntimeResult<bool>,
{
    drive(state, transport, clock, page, options, should_stop).await
}

/// State synchronization and fetch policy belong to the environment running the tasks.
pub(crate) trait Environment {
    type Runtime: TaskRuntime + 'static;
    fn execution(&mut self) -> &mut Execution<Self::Runtime>;
    fn sync_state(&mut self, state: &mut impl StateProvider) -> RuntimeResult<()>;
    fn cookies_changed(&mut self, state: &impl StateProvider) -> RuntimeResult<()>;
    fn check_request(&self, destination: FetchDestination, url: &Url) -> Result<(), &'static str>;
    fn check_response(
        &self,
        destination: FetchDestination,
        response: &HttpResponse,
    ) -> Result<(), &'static str>;
}

pub(crate) async fn drive<E: Environment>(
    state: &mut impl StateProvider,
    transport: &impl HttpTransport,
    clock: &impl Clock,
    env: &mut E,
    options: EventLoopOptions,
    mut should_stop: impl FnMut(&mut E) -> RuntimeResult<bool>,
) -> RuntimeResult<EventLoopReport> {
    let mut in_flight: FuturesUnordered<HopFuture<'_>> = FuturesUnordered::new();
    let mut counters = LoopCounters::new(options.max_turns);
    let deadline_ms = options.timeout.map(|d| {
        let dur_ms = u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
        clock.now_ms().saturating_add(dur_ms)
    });

    loop {
        if should_stop(env)? {
            let idle = in_flight.is_empty() && env.execution().next_timer_delay().is_none();
            return Ok(counters.into_report(idle));
        }

        // 1. Drain any newly queued JS `fetch()` requests and launch their first hop.
        drain_and_launch_fetches(state, transport, env, &mut in_flight, &mut counters)?;

        if counters.exhausted() || deadline_ms.is_some_and(|dl| clock.now_ms() >= dl) {
            return Ok(counters.into_report(false));
        }

        let next_delay = env.execution().next_timer_delay();
        if in_flight.is_empty() && next_delay.is_none() {
            return Ok(counters.into_report(true));
        }

        // 2. Fire immediately-due timers without going through a zero-duration sleep.
        if next_delay == Some(Duration::ZERO) {
            counters.advance_timers_and_sync(state, env, Duration::ZERO)?;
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
                        env,
                        outcome,
                        &mut in_flight,
                        &mut counters,
                    )?;
                }
            }
            (false, Some(dur)) => {
                clock.sleep(dur).await;
                if sleep_is_deadline {
                    return Ok(counters.into_report(false));
                }
                counters.advance_timers_and_sync(state, env, dur)?;
            }
            (true, Some(dur)) => {
                let sleep_fut = pin!(clock.sleep(dur));
                match select(in_flight.next(), sleep_fut).await {
                    Either::Left((Some(outcome), _)) => {
                        handle_hop_outcome(
                            state,
                            transport,
                            env,
                            outcome,
                            &mut in_flight,
                            &mut counters,
                        )?;

                        let elapsed_ms = clock.now_ms().saturating_sub(wait_started_ms);
                        if elapsed_ms > 0
                            && env.execution().next_timer_delay().is_some()
                            && !counters.exhausted()
                        {
                            counters.advance_timers_and_sync(
                                state,
                                env,
                                Duration::from_millis(elapsed_ms),
                            )?;
                        }
                    }
                    Either::Left((None, _)) => {}
                    Either::Right(((), _)) => {
                        if sleep_is_deadline {
                            return Ok(counters.into_report(false));
                        }
                        counters.advance_timers_and_sync(state, env, dur)?;
                    }
                }
            }
            (false, None) => unreachable!("checked above"),
        }
    }
}

fn push_hop<'a, S, T>(
    state: &mut S,
    transport: &'a T,
    env: &mut impl Environment,
    flight: InFlightState,
    in_flight: &mut FuturesUnordered<HopFuture<'a>>,
    counters: &mut LoopCounters,
) -> RuntimeResult<()>
where
    S: StateProvider,
    T: HttpTransport,
{
    if let Err(reason) = env.check_request(flight.destination, &flight.url) {
        return counters.reject_fetch_and_sync(state, env, flight.id, reason);
    }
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
    Ok(())
}

fn drain_and_launch_fetches<'a, S, T>(
    state: &mut S,
    transport: &'a T,
    env: &mut impl Environment,
    in_flight: &mut FuturesUnordered<HopFuture<'a>>,
    counters: &mut LoopCounters,
) -> RuntimeResult<()>
where
    S: StateProvider,
    T: HttpTransport,
{
    if !env.execution().has_pending_fetches() {
        return Ok(());
    }
    // Flush any `cookie` writes before reading outgoing cookies.
    env.sync_state(state)?;

    let requests: Vec<FetchRequest> = env.execution().drain_fetch_requests();
    for req in requests {
        let Ok(url) = Url::parse(&req.url) else {
            counters.reject_fetch_and_sync(
                state,
                env,
                req.id,
                &format!("invalid fetch URL: {}", req.url),
            )?;
            continue;
        };
        let flight = InFlightState {
            destination: req.destination,
            id: req.id,
            url,
            method: req.method,
            headers: req.headers,
            body: req.body,
            hops: 0,
        };
        push_hop(state, transport, env, flight, in_flight, counters)?;
    }
    Ok(())
}

fn handle_hop_outcome<'a, S, T>(
    state: &mut S,
    transport: &'a T,
    env: &mut impl Environment,
    outcome: HopOutcome,
    in_flight: &mut FuturesUnordered<HopFuture<'a>>,
    counters: &mut LoopCounters,
) -> RuntimeResult<()>
where
    S: StateProvider,
    T: HttpTransport,
{
    let mut flight = outcome.state;
    let resp = match outcome.result {
        Ok(resp) => resp,
        Err(err) => {
            return counters.reject_fetch_and_sync(state, env, flight.id, err.message());
        }
    };

    // Apply every `Set-Cookie` header on this hop immediately and notify the environment.
    if !resp.set_cookies.is_empty() {
        for raw_cookie in &resp.set_cookies {
            apply_set_cookie_header(state.cookies_mut(), raw_cookie, &flight.url)?;
        }
        env.cookies_changed(state)?;
    }

    // Follow HTTP redirects per WHATWG Fetch.
    if resp.is_redirect() {
        if let Some(loc) = resp.location.as_deref() {
            if flight.hops >= MAX_REDIRECT_HOPS {
                return counters.reject_fetch_and_sync(state, env, flight.id, "too many redirects");
            }

            let next_url = match flight.url.join(loc) {
                Ok(u) => u,
                Err(err) => {
                    return counters.reject_fetch_and_sync(
                        state,
                        env,
                        flight.id,
                        &format!("invalid redirect location: {err}"),
                    );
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
            return push_hop(state, transport, env, flight, in_flight, counters);
        }
    }

    if let Err(reason) = env.check_response(flight.destination, &resp) {
        return counters.reject_fetch_and_sync(state, env, flight.id, reason);
    }
    let fetch_response = FetchResponse {
        status: resp.status.as_u16(),
        status_text: resp.status.canonical_reason().unwrap_or("").to_string(),
        url: flight.url.to_string(),
        headers: resp.headers,
        body: resp.body,
    };
    counters.resolve_fetch_and_sync(state, env, flight.id, fetch_response)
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
    async fn form_navigation_commits_only_allowed_iframe_responses() {
        let transport = AsyncMockTransport(|req: HttpRequest| async move {
            assert_eq!(req.url.host_str(), Some("app.test"));
            let mut response = HttpResponse {
                status: StatusCode::OK,
                headers: vec![],
                set_cookies: vec![],
                location: None,
                body: b"<p>received</p>".to_vec(),
            };
            match req.url.path() {
                "/submit" => assert_eq!(req.url.query(), Some("q=%82%A0")),
                "/post" => {
                    assert_eq!(req.method, "POST");
                    assert_eq!(req.body.as_deref(), Some(b"q=test".as_slice()));
                }
                "/redirect" => {
                    response.status = StatusCode::FOUND;
                    response.location = Some("https://other.test/".into());
                }
                "/blocked" => response
                    .headers
                    .push(("X-Frame-Options".into(), "DENY".into())),
                "/plain" => response
                    .headers
                    .push(("Content-Type".into(), "text/plain".into())),
                other => panic!("unexpected request: {other}"),
            }
            Ok(response)
        });
        let mut browser = Browser::new(MemoryStateProvider::new(), transport);
        let mut page = Page::load_with_state(
            Url::parse("https://app.test/").unwrap(),
            "<body></body>",
            browser.state(),
        )
        .unwrap();
        page.eval_to_string(r#"
            globalThis.loaded = [];
            for (const action of ["/submit", "/post", "/redirect", "/blocked", "/plain", "https://other.test/"]) {
                const frame = document.createElement("iframe");
                frame.name = "target" + document.getElementsByTagName("iframe").length;
                document.body.appendChild(frame);
                const form = document.createElement("form");
                form.target = frame.name;
                form.action = action;
                form.acceptCharset = "Shift_JIS";
                const input = document.createElement("input");
                input.name = "q";
                input.value = action === "/post" ? "test" : "あ";
                if (action === "/post") form.method = "POST";
                form.appendChild(input);
                document.body.appendChild(form);
                form.submit();
                frame.onload = () => loaded.push(frame.contentWindow.location.href + ":" + frame.contentDocument.querySelector("p").textContent);
            }
        "#).unwrap();
        let report = run_until_idle(
            &mut browser,
            &TokioClock::new(),
            &mut page,
            EventLoopOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(report.fetches_settled, 6);
        assert_eq!(
            page.eval_to_string("loaded.sort().join('|')").unwrap(),
            "https://app.test/post:received|https://app.test/submit?q=%82%A0:received"
        );
    }

    #[tokio::test]
    async fn timer_cookie_writes_reach_fetch_and_response_cookies_reach_its_continuation() {
        let transport = AsyncMockTransport(|req: HttpRequest| async move {
            assert_eq!(req.cookie_header.as_deref(), Some("before=1"));
            Ok(HttpResponse {
                status: StatusCode::OK,
                headers: vec![],
                set_cookies: vec!["after=2; Path=/".into()],
                location: None,
                body: vec![],
            })
        });
        let mut browser = Browser::new(MemoryStateProvider::new(), transport);
        let mut page = Page::load_with_state(
            Url::parse("https://app.test/").unwrap(),
            "<body></body>",
            browser.state(),
        )
        .unwrap();
        page.eval_to_string(
            r#"
            setTimeout(() => {
                document.cookie = 'before=1';
                fetch('/').then(() => { globalThis.seen = document.cookie; });
            }, 0)
        "#,
        )
        .unwrap();
        let report = run_until_idle(
            &mut browser,
            &VirtualClock::default(),
            &mut page,
            EventLoopOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!((report.timers_fired, report.fetches_settled), (1, 1));
        assert!(page.eval_to_string("seen").unwrap().contains("after=2"));
    }

    #[tokio::test]
    async fn event_loop_runs_concurrent_fetches_and_timers_to_idle() {
        let transport = AsyncMockTransport(|req: HttpRequest| async move {
            match req.url.path() {
                "/slow" => {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    Ok(HttpResponse {
                        status: StatusCode::OK,
                        headers: vec![("content-type".into(), "text/plain".into())],
                        set_cookies: vec![],
                        location: None,
                        body: b"S".to_vec(),
                    })
                }
                "/fast" => {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    Ok(HttpResponse {
                        status: StatusCode::OK,
                        headers: vec![("content-type".into(), "text/plain".into())],
                        set_cookies: vec![],
                        location: None,
                        body: b"F".to_vec(),
                    })
                }
                "/chained" => Ok(HttpResponse {
                    status: StatusCode::OK,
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
                        status: StatusCode::FOUND,
                        headers: vec![],
                        set_cookies: vec![
                            "sid=secret; Path=/; HttpOnly".into(),
                            "theme=dark; Path=/".into(),
                        ],
                        location: Some("/dashboard".into()),
                        body: vec![],
                    }),
                    "/dashboard" => Ok(HttpResponse {
                        status: StatusCode::OK,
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

    #[tokio::test]
    async fn event_loop_run_until_stops_early_while_interval_is_pending() {
        let transport = AsyncMockTransport(|_req: HttpRequest| async {
            Err(HttpError::new("unexpected fetch"))
        });
        let mut browser = Browser::new(MemoryStateProvider::new(), transport);
        let clock = VirtualClock::default();
        let url = Url::parse("https://early.test/").unwrap();
        let mut page =
            Page::load_with_state(url, "<html><body></body></html>", browser.state()).unwrap();

        page.eval_to_string(
            r#"
            globalThis.ready = false;
            globalThis.heartbeats = 0;
            setInterval(() => { heartbeats += 1; }, 1000);
            setTimeout(() => { ready = true; }, 50);
            "#,
        )
        .unwrap();

        let report = run_until(
            &mut browser,
            &clock,
            &mut page,
            EventLoopOptions {
                max_turns: 100,
                timeout: Some(Duration::from_secs(10)),
            },
            |p| Ok(p.eval_to_string("String(globalThis.ready)")? == "true"),
        )
        .await
        .unwrap();

        assert!(!report.idle);
        assert_eq!(report.timers_fired, 1);
        assert_eq!(clock.now_ms(), 50);
        assert_eq!(
            page.eval_to_string("ready + '|' + heartbeats").unwrap(),
            "true|0"
        );
    }
}
