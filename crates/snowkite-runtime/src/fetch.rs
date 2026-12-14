//! Pure-Rust, runtime-agnostic pending `fetch()` request queue.
//!
//! JS `fetch()` allocates a monotonic request ID via `core.enqueueFetch(...)`
//! and returns a `Promise<Response>`. The host event loop drains pending
//! [`FetchRequest`]s, performs HTTP I/O asynchronously, and settles each
//! promise through the page's `resolveFetch` / `rejectFetch` hooks
//! (`Page::resolve_fetch` / `Page::reject_fetch`).

use std::collections::VecDeque;

use snowkite_v8::FetchDestination;

/// An outbound HTTP request queued by a page for fetch or iframe navigation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRequest {
    pub destination: FetchDestination,
    pub id: u32,
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

/// An HTTP response delivered back to JS to resolve a pending `fetch()` promise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchResponse {
    pub status: u16,
    pub status_text: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Pure-Rust FIFO queue of pending outbound `fetch()` requests for a single page.
#[derive(Debug, Default)]
pub(crate) struct FetchQueue {
    next_id: u32,
    pending: VecDeque<FetchRequest>,
}

impl FetchQueue {
    /// Enqueue a new outbound `fetch()` request and return its non-zero ID.
    pub(crate) fn enqueue(
        &mut self,
        destination: FetchDestination,
        url: String,
        method: String,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
    ) -> u32 {
        let mut id = self.next_id.wrapping_add(1);
        if id == 0 {
            id = 1;
        }
        self.next_id = id;
        self.pending.push_back(FetchRequest {
            destination,
            id,
            url,
            method,
            headers,
            body,
        });
        id
    }

    /// Drain all queued requests in FIFO order.
    pub(crate) fn drain_pending(&mut self) -> Vec<FetchRequest> {
        self.pending.drain(..).collect()
    }

    /// Returns `true` if at least one un-drained request is queued.
    pub(crate) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enqueue_assigns_monotonic_non_zero_ids_and_drains_fifo() {
        let mut q = FetchQueue::default();
        assert!(!q.has_pending());

        let id1 = q.enqueue(
            FetchDestination::Fetch,
            "https://example.com/a".into(),
            "GET".into(),
            vec![("accept".into(), "application/json".into())],
            None,
        );
        let id2 = q.enqueue(
            FetchDestination::Fetch,
            "https://example.com/b".into(),
            "POST".into(),
            vec![],
            Some(b"payload".to_vec()),
        );
        assert_eq!(id1, 1);
        assert_eq!(id2, 2);
        assert!(q.has_pending());

        let drained = q.drain_pending();
        assert_eq!(drained.len(), 2);
        assert_eq!(drained[0].id, 1);
        assert_eq!(drained[0].url, "https://example.com/a");
        assert_eq!(drained[0].body, None);
        assert_eq!(drained[1].id, 2);
        assert_eq!(drained[1].method, "POST");
        assert_eq!(drained[1].body.as_deref(), Some(&b"payload"[..]));
        assert!(!q.has_pending());
        assert!(q.drain_pending().is_empty());
    }

    #[test]
    fn enqueue_skips_zero_on_u32_wraparound() {
        let mut q = FetchQueue {
            next_id: u32::MAX,
            pending: VecDeque::new(),
        };
        assert_eq!(
            q.enqueue(
                FetchDestination::Fetch,
                "https://a.test/".into(),
                "GET".into(),
                vec![],
                None
            ),
            1
        );
    }

    #[test]
    fn dom_shim_fetch_queues_requests_and_settles_responses_and_errors() {
        let dom = snowkite_v8::DomHandle::new(
            "<html><body></body></html>",
            "https://api.test/app/index.html",
        );
        let initial_page_state = snowkite_v8::InitialPageState::for_url(dom.base_url());
        let host = crate::host::PageHost::new_handle();
        let mut rt =
            snowkite_v8::JsRuntime::with_dom_shim(dom, &initial_page_state, host.clone()).unwrap();

        assert!(!host.borrow().has_pending_fetches());

        rt.eval_to_string(
            r#"
            globalThis.results = {};

            fetch("../v1/items", {
                headers: { "X-Custom": "abc", "Accept": "application/json" },
            }).then(async (res) => {
                const clone = res.clone();
                const data = await res.json();
                const text = await clone.text();
                let secondReadFailed = false;
                try {
                    await res.text();
                } catch (e) {
                    secondReadFailed = e instanceof TypeError;
                }
                results.get = [
                    res.ok,
                    res.status,
                    res.statusText,
                    res.url,
                    res.headers.get("content-type"),
                    res.headers.get("X-Multi"),
                    res.bodyUsed,
                    secondReadFailed,
                    data.count,
                    text.length,
                ].join("|");
            });

            fetch("https://api.test/upload", {
                method: "post",
                headers: [["Content-Type", "application/octet-stream"]],
                body: new Uint8Array([1, 2, 3, 4]),
            }).then(async (res) => {
                const bytes = await res.bytes();
                results.post = res.status + "|" + Array.from(bytes).join(",");
            });

            fetch("/fail").catch((err) => {
                results.fail = err.name + ":" + err.message;
            });

            fetch("/bad-get", { method: "GET", body: "nope" }).catch((err) => {
                results.badGet = err.name;
            });
            "#,
        )
        .unwrap();

        assert!(host.borrow().has_pending_fetches());
        let reqs = host.borrow_mut().drain_fetch_requests();
        assert!(!host.borrow().has_pending_fetches());
        assert_eq!(reqs.len(), 3);

        assert_eq!(reqs[0].url, "https://api.test/v1/items");
        assert_eq!(reqs[0].method, "GET");
        assert_eq!(reqs[0].body, None);
        assert!(reqs[0].headers.contains(&("x-custom".into(), "abc".into())));
        assert!(reqs[0]
            .headers
            .contains(&("accept".into(), "application/json".into())));

        assert_eq!(reqs[1].url, "https://api.test/upload");
        assert_eq!(reqs[1].method, "POST");
        assert_eq!(reqs[1].body.as_deref(), Some(&[1u8, 2, 3, 4][..]));

        assert_eq!(reqs[2].url, "https://api.test/fail");

        let mut hooks = rt.hooks().unwrap();
        hooks
            .resolve_fetch(
                reqs[0].id,
                200,
                "OK",
                "https://api.test/v1/items",
                &[
                    ("Content-Type".into(), "application/json".into()),
                    ("X-Multi".into(), "one".into()),
                    ("X-Multi".into(), "two".into()),
                ],
                br#"{"count":42}"#.to_vec(),
            )
            .unwrap();

        hooks
            .resolve_fetch(
                reqs[1].id,
                201,
                "Created",
                "https://api.test/upload",
                &[],
                vec![9, 8, 7],
            )
            .unwrap();

        hooks
            .reject_fetch(reqs[2].id, "network unreachable")
            .unwrap();

        assert_eq!(
            rt.eval_to_string("results.get").unwrap(),
            "true|200|OK|https://api.test/v1/items|application/json|one, two|true|true|42|12"
        );
        assert_eq!(rt.eval_to_string("results.post").unwrap(), "201|9,8,7");
        assert_eq!(
            rt.eval_to_string("results.fail").unwrap(),
            "TypeError:network unreachable"
        );
        assert_eq!(rt.eval_to_string("results.badGet").unwrap(), "TypeError");
    }

    #[test]
    fn dom_shim_headers_case_insensitive_operations() {
        let dom =
            snowkite_v8::DomHandle::new("<html><body></body></html>", "https://headers.test/");
        let initial_page_state = snowkite_v8::InitialPageState::for_url(dom.base_url());
        let host = crate::host::PageHost::new_handle();
        let mut rt = snowkite_v8::JsRuntime::with_dom_shim(dom, &initial_page_state, host).unwrap();

        let out = rt
            .eval_to_string(
                r#"
                const h = new Headers({ "X-Alpha": "1", "x-beta": "2" });
                h.append("x-alpha", "3");
                h.set("X-Beta", "20");
                const hadBeta = h.has("X-BETA");
                h.delete("x-beta");
                const entries = Array.from(h.entries()).map(([k, v]) => k + "=" + v).join(";");
                [h.get("x-alpha"), hadBeta, h.has("x-beta"), entries].join("|");
                "#,
            )
            .unwrap();

        assert_eq!(out, "1, 3|true|false|x-alpha=1, 3");
    }

    #[test]
    fn dom_shim_xhr_queues_fetches_and_dispatches_lifecycle_events() {
        let dom =
            snowkite_v8::DomHandle::new("<html><body></body></html>", "https://xhr.test/app/");
        let initial_page_state = snowkite_v8::InitialPageState::for_url(dom.base_url());
        let host = crate::host::PageHost::new_handle();
        let mut rt =
            snowkite_v8::JsRuntime::with_dom_shim(dom, &initial_page_state, host.clone()).unwrap();

        rt.eval_to_string(
            r#"
            globalThis.xhrLog = [];

            const x1 = new XMLHttpRequest();
            x1.onreadystatechange = () => xhrLog.push("x1:rs=" + x1.readyState);
            x1.onload = () => xhrLog.push("x1:load=" + x1.status + ":" + x1.responseText + ":" + x1.getResponseHeader("X-Trace"));
            x1.open("POST", "../api/todo");
            x1.setRequestHeader("X-Token", "secret");
            x1.send('{"title":"ship"}');

            const x2 = new XMLHttpRequest();
            x2.responseType = "json";
            x2.addEventListener("load", () => xhrLog.push("x2:json=" + x2.response.count));
            x2.open("GET", "/api/stats");
            x2.send();

            const x3 = new XMLHttpRequest();
            x3.onerror = () => xhrLog.push("x3:error=" + x3.status);
            x3.open("GET", "/api/down");
            x3.send();

            const x4 = new XMLHttpRequest();
            x4.onabort = () => xhrLog.push("x4:abort");
            x4.open("GET", "/api/cancel");
            x4.send();
            x4.abort();
            "#,
        )
        .unwrap();

        let pending = host.borrow_mut().drain_fetch_requests();
        assert_eq!(pending.len(), 4);
        assert_eq!(pending[0].method, "POST");
        assert_eq!(pending[0].url, "https://xhr.test/api/todo");
        assert!(pending[0]
            .headers
            .contains(&("x-token".to_string(), "secret".to_string())));
        assert_eq!(
            pending[0].body.as_deref(),
            Some(b"{\"title\":\"ship\"}".as_slice())
        );

        let mut hooks = rt.hooks().unwrap();
        hooks
            .resolve_fetch(
                pending[0].id,
                201,
                "Created",
                &pending[0].url,
                &[("X-Trace".to_string(), "t-99".to_string())],
                b"created".to_vec(),
            )
            .unwrap();
        hooks
            .resolve_fetch(
                pending[1].id,
                200,
                "OK",
                &pending[1].url,
                &[("Content-Type".to_string(), "application/json".to_string())],
                br#"{"count":42}"#.to_vec(),
            )
            .unwrap();
        hooks
            .reject_fetch(pending[2].id, "connection reset")
            .unwrap();
        // Resolving an aborted request must be ignored.
        hooks
            .resolve_fetch(
                pending[3].id,
                200,
                "OK",
                &pending[3].url,
                &[],
                b"late".to_vec(),
            )
            .unwrap();

        let log = rt.eval_to_string("xhrLog.join('|')").unwrap();
        assert!(
            log.contains("x1:rs=1")
                && log.contains("x1:rs=2")
                && log.contains("x1:rs=3")
                && log.contains("x1:rs=4")
                && log.contains("x1:load=201:created:t-99"),
            "unexpected x1 log: {log}"
        );
        assert!(log.contains("x2:json=42"), "unexpected x2 log: {log}");
        assert!(log.contains("x3:error=0"), "unexpected x3 log: {log}");
        assert!(log.contains("x4:abort"), "unexpected x4 log: {log}");
    }
}
