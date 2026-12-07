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
}
