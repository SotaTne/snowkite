//! Shared in-memory HTTP cache for immutable WPT `/resources/*` harness assets.
//!
//! Each WPT file runs in an isolated `Browser` session against `python3 wpt serve`,
//! which would otherwise serve `/resources/testharness.js` (~160KB) and
//! `/resources/testharnessreport.js` redundantly thousands of times. Wrapping
//! `ReqwestTransport` at the test-runner boundary eliminates those round-trips
//! and configures the harness report for headless result collection.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};

use snowkite_io::{HttpError, HttpRequest, HttpResponse, HttpTransport, StatusCode};

// The runner receives results from the harness completion callback. The HTML
// result table can create thousands of DOM nodes per test file.
const DISABLE_HARNESS_OUTPUT: &[u8] =
    b"\nif (typeof globalThis.setup === 'function') globalThis.setup({ output: false });\n";

/// Thread-safe cache shared across all WPT worker threads for a single run.
pub type WptResourceCache = Arc<RwLock<HashMap<String, HttpResponse>>>;

pub fn new_resource_cache() -> WptResourceCache {
    Arc::new(RwLock::new(HashMap::new()))
}

/// [`HttpTransport`] decorator that caches immutable `GET /resources/*` responses
/// (no query string, no request body, `2xx`, no `Set-Cookie`).
#[derive(Clone)]
pub struct CachingWptTransport<T> {
    inner: T,
    cache: WptResourceCache,
}

impl<T> CachingWptTransport<T> {
    pub fn new(inner: T, cache: WptResourceCache) -> Self {
        Self { inner, cache }
    }
}

fn cache_key(req: &HttpRequest) -> Option<String> {
    if !req.method.eq_ignore_ascii_case("GET") {
        return None;
    }
    if req.body.is_some() || req.url.query().is_some() {
        return None;
    }
    if !req.url.path().starts_with("/resources/") {
        return None;
    }
    Some(req.url.as_str().to_string())
}

impl<T: HttpTransport> HttpTransport for CachingWptTransport<T> {
    type Future<'a>
        = Pin<Box<dyn Future<Output = Result<HttpResponse, HttpError>> + 'a>>
    where
        Self: 'a;

    fn send(&self, request: HttpRequest) -> Self::Future<'_> {
        let Some(key) = cache_key(&request) else {
            return Box::pin(self.inner.send(request));
        };

        if let Ok(guard) = self.cache.read() {
            if let Some(hit) = guard.get(&key) {
                let cloned = hit.clone();
                return Box::pin(async move { Ok(cloned) });
            }
        }

        let is_harness_report = request.url.path() == "/resources/testharnessreport.js";
        let cache = Arc::clone(&self.cache);
        let fut = self.inner.send(request);
        Box::pin(async move {
            let mut resp = fut.await?;
            if resp.is_success() && resp.set_cookies.is_empty() {
                if is_harness_report && resp.status == StatusCode::OK {
                    resp.body.extend_from_slice(DISABLE_HARNESS_OUTPUT);
                    resp.headers.retain(|(name, _)| {
                        !name.eq_ignore_ascii_case("content-length")
                            && !name.eq_ignore_ascii_case("etag")
                    });
                }
                if let Ok(mut guard) = cache.write() {
                    guard.insert(key, resp.clone());
                }
            }
            Ok(resp)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::future::{ready, Ready};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use url::Url;

    use super::*;

    #[derive(Clone)]
    struct CountingTransport {
        calls: Arc<AtomicUsize>,
        set_cookie: bool,
    }

    impl CountingTransport {
        fn new(set_cookie: bool) -> (Self, Arc<AtomicUsize>) {
            let calls = Arc::new(AtomicUsize::new(0));
            (
                Self {
                    calls: Arc::clone(&calls),
                    set_cookie,
                },
                calls,
            )
        }
    }

    impl HttpTransport for CountingTransport {
        type Future<'a>
            = Ready<Result<HttpResponse, HttpError>>
        where
            Self: 'a;

        fn send(&self, _request: HttpRequest) -> Self::Future<'_> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            ready(Ok(HttpResponse {
                status: StatusCode::OK,
                headers: vec![("content-type".into(), "application/javascript".into())],
                set_cookies: if self.set_cookie {
                    vec!["a=1".into()]
                } else {
                    Vec::new()
                },
                location: None,
                body: b"/* testharness */".to_vec(),
            }))
        }
    }

    #[tokio::test]
    async fn caches_static_resources_across_clones() {
        let (mock, calls) = CountingTransport::new(false);
        let cache = new_resource_cache();
        let t1 = CachingWptTransport::new(mock.clone(), Arc::clone(&cache));
        let t2 = CachingWptTransport::new(mock, cache);
        let url = Url::parse("http://localhost:8000/resources/testharness.js").unwrap();

        let r1 = t1.send(HttpRequest::get(url.clone(), None)).await.unwrap();
        let r2 = t2.send(HttpRequest::get(url, None)).await.unwrap();

        assert_eq!(r1, r2);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn disables_html_output_in_the_cached_harness_report() {
        let (mock, calls) = CountingTransport::new(false);
        let transport = CachingWptTransport::new(mock, new_resource_cache());
        let report = Url::parse("http://localhost:8000/resources/testharnessreport.js").unwrap();
        let first = transport
            .send(HttpRequest::get(report.clone(), None))
            .await
            .unwrap();
        let cached = transport
            .send(HttpRequest::get(report, None))
            .await
            .unwrap();

        assert!(first.body.starts_with(b"/* testharness */"));
        assert!(first.body.ends_with(DISABLE_HARNESS_OUTPUT));
        assert_eq!(first, cached);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn bypasses_non_resources_queries_posts_and_set_cookie_responses() {
        let (mock, calls) = CountingTransport::new(false);
        let transport = CachingWptTransport::new(mock, new_resource_cache());

        // Test page itself is never cached.
        let page = Url::parse("http://localhost:8000/dom/nodes/a.html").unwrap();
        transport
            .send(HttpRequest::get(page.clone(), None))
            .await
            .unwrap();
        transport.send(HttpRequest::get(page, None)).await.unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 2);

        // Query-string resource is never cached.
        let with_query =
            Url::parse("http://localhost:8000/resources/testharness.js?pipe=status(200)").unwrap();
        transport
            .send(HttpRequest::get(with_query.clone(), None))
            .await
            .unwrap();
        transport
            .send(HttpRequest::get(with_query, None))
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 4);

        // POST is never cached.
        let mut post = HttpRequest::get(
            Url::parse("http://localhost:8000/resources/testharness.js").unwrap(),
            None,
        );
        post.method = "POST".to_string();
        transport.send(post.clone()).await.unwrap();
        transport.send(post).await.unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 6);

        // Responses with Set-Cookie are never cached.
        let (cookie_mock, cookie_calls) = CountingTransport::new(true);
        let cookie_transport = CachingWptTransport::new(cookie_mock, new_resource_cache());
        let res = Url::parse("http://localhost:8000/resources/testharness.js").unwrap();
        cookie_transport
            .send(HttpRequest::get(res.clone(), None))
            .await
            .unwrap();
        cookie_transport
            .send(HttpRequest::get(res, None))
            .await
            .unwrap();
        assert_eq!(cookie_calls.load(Ordering::Relaxed), 2);
    }
}
