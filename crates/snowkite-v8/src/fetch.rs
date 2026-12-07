//! Pure-Rust, runtime-agnostic pending `fetch()` request queue.
//!
//! JS `fetch()` allocates a monotonic request ID via `core.enqueueFetch(...)`
//! and returns a `Promise<Response>`. The host event loop drains pending
//! [`FetchRequest`]s, performs HTTP I/O asynchronously, and settles each
//! promise via `JsRuntime::resolve_fetch` / `JsRuntime::reject_fetch`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

/// An outbound HTTP request queued by page scripts via `fetch()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRequest {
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

/// Pure-Rust FIFO queue of pending outbound `fetch()` requests for a single isolate.
#[derive(Debug, Default)]
pub(crate) struct FetchQueue {
    next_id: u32,
    pending: VecDeque<FetchRequest>,
}

pub(crate) type FetchQueueHandle = Rc<RefCell<FetchQueue>>;

impl FetchQueue {
    /// Enqueue a new outbound `fetch()` request and return its non-zero ID.
    pub(crate) fn enqueue(
        &mut self,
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

impl crate::isolate::JsRuntime {
    /// Return `true` if page scripts have queued at least one un-drained `fetch()` request
    /// (pure Rust O(1) check, never enters V8).
    pub fn has_pending_fetches(&self) -> bool {
        self.fetches().borrow().has_pending()
    }

    /// Drain all outbound `fetch()` requests queued by page scripts in FIFO order.
    pub fn drain_fetch_requests(&self) -> Vec<FetchRequest> {
        self.fetches().borrow_mut().drain_pending()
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
            "https://example.com/a".into(),
            "GET".into(),
            vec![("accept".into(), "application/json".into())],
            None,
        );
        let id2 = q.enqueue(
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
            q.enqueue("https://a.test/".into(), "GET".into(), vec![], None),
            1
        );
    }

    #[test]
    fn dom_shim_fetch_queues_requests_and_settles_responses_and_errors() {
        let dom = crate::DomHandle::new(
            "<html><body></body></html>",
            "https://api.test/app/index.html",
        );
        let mut rt = crate::JsRuntime::with_dom_shim(dom).unwrap();

        assert!(!rt.has_pending_fetches());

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

        assert!(rt.has_pending_fetches());
        let reqs = rt.drain_fetch_requests();
        assert!(!rt.has_pending_fetches());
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

        rt.hooks()
            .resolve_fetch(
                reqs[0].id,
                FetchResponse {
                    status: 200,
                    status_text: "OK".into(),
                    url: "https://api.test/v1/items".into(),
                    headers: vec![
                        ("Content-Type".into(), "application/json".into()),
                        ("X-Multi".into(), "one".into()),
                        ("X-Multi".into(), "two".into()),
                    ],
                    body: br#"{"count":42}"#.to_vec(),
                },
            )
            .unwrap();

        rt.hooks()
            .resolve_fetch(
                reqs[1].id,
                FetchResponse {
                    status: 201,
                    status_text: "Created".into(),
                    url: "https://api.test/upload".into(),
                    headers: vec![],
                    body: vec![9, 8, 7],
                },
            )
            .unwrap();

        rt.hooks()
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
        let dom = crate::DomHandle::new("<html><body></body></html>", "https://headers.test/");
        let mut rt = crate::JsRuntime::with_dom_shim(dom).unwrap();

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
}
