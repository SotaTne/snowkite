//! Per-page host callback implementation owning the browser task queues
//! (`TimerQueue`, `FetchQueue`, `ConsoleQueue`).

use std::cell::RefCell;
use std::rc::Rc;

use snowkite_v8::{HostCallbacks, JsValue};

use crate::console::{ConsoleMessage, ConsoleQueue};
use crate::fetch::{FetchQueue, FetchRequest};
use crate::timers::TimerQueueHandle;

/// Owns all JS -> Rust queues for a single [`crate::Page`] and implements
/// [`snowkite_v8::HostCallbacks`].
#[derive(Default)]
pub(crate) struct PageHost {
    timers: TimerQueueHandle,
    fetches: FetchQueue,
    console: ConsoleQueue,
}

pub(crate) type PageHostHandle = Rc<RefCell<PageHost>>;

impl PageHost {
    pub(crate) fn new_handle() -> PageHostHandle {
        Rc::new(RefCell::new(Self::default()))
    }

    pub(crate) fn timers(&self) -> TimerQueueHandle {
        Rc::clone(&self.timers)
    }

    pub(crate) fn next_timer_delay_ms(&self) -> Option<u64> {
        self.timers.borrow().next_delay_ms()
    }

    pub(crate) fn has_pending_fetches(&self) -> bool {
        self.fetches.has_pending()
    }

    pub(crate) fn drain_fetch_requests(&mut self) -> Vec<FetchRequest> {
        self.fetches.drain_pending()
    }

    pub(crate) fn drain_console_messages(&mut self) -> Vec<ConsoleMessage> {
        self.console.drain()
    }
}

impl HostCallbacks for PageHost {
    fn schedule_timer(&mut self, delay_ms: f64, repeat: bool) -> u32 {
        self.timers.borrow_mut().schedule(delay_ms, repeat)
    }

    fn clear_timer(&mut self, id: u32) {
        self.timers.borrow_mut().clear(id);
    }

    fn enqueue_fetch(
        &mut self,
        url: String,
        method: String,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
    ) -> u32 {
        self.fetches.enqueue(url, method, headers, body)
    }

    fn console_call(&mut self, kind: String, args: Vec<JsValue>) {
        self.console.push(kind, args);
    }
}

#[cfg(test)]
mod tests {
    use snowkite_v8::{DomHandle, DomShimOptions, JsRuntime};

    use super::*;

    #[test]
    fn page_host_timers_respect_delay_order_clear_intervals_and_microtasks() {
        let dom = DomHandle::new("<html><body></body></html>", "https://timers.test/");
        let opts = DomShimOptions::for_url(dom.base_url());
        let host = PageHost::new_handle();
        let mut rt = JsRuntime::with_dom_shim_and_host(dom, &opts, host.clone()).unwrap();

        rt.eval_to_string(
            r#"
            globalThis.events = [];
            const cancelled = setTimeout(() => events.push("cancelled"), 5);
            clearTimeout(cancelled);

            setTimeout((label) => {
                events.push(label);
                Promise.resolve().then(() => events.push("micro-after-t1"));
            }, 0, "t1");
            setTimeout(() => events.push("t2"), 0);
            setTimeout(() => events.push("late"), 25);

            let ticks = 0;
            const iv = setInterval(() => {
                ticks += 1;
                events.push("iv-" + ticks);
                if (ticks === 2) clearInterval(iv);
            }, 10);
            "#,
        )
        .unwrap();

        assert_eq!(host.borrow().next_timer_delay_ms(), Some(0));
        let timers = host.borrow().timers();
        let fired = crate::timers::advance(&timers, 50, 100, |due| {
            rt.hooks().invoke_timer(due.id, due.keep_callback)
        })
        .unwrap();
        assert_eq!(fired, 5);
        assert_eq!(host.borrow().next_timer_delay_ms(), None);
        assert_eq!(
            rt.eval_to_string("events.join('|')").unwrap(),
            "t1|micro-after-t1|t2|iv-1|iv-2|late"
        );
    }

    #[test]
    fn page_host_fetch_queues_requests_and_settles_responses_and_errors() {
        let dom = DomHandle::new(
            "<html><body></body></html>",
            "https://api.test/app/index.html",
        );
        let opts = DomShimOptions::for_url(dom.base_url());
        let host = PageHost::new_handle();
        let mut rt = JsRuntime::with_dom_shim_and_host(dom, &opts, host.clone()).unwrap();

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

        rt.hooks()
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

        rt.hooks()
            .resolve_fetch(
                reqs[1].id,
                201,
                "Created",
                "https://api.test/upload",
                &[],
                vec![9, 8, 7],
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
}
