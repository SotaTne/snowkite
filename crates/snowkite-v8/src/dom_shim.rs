//! Kitesurf `dom-shim` bootstrap wiring over a V8 Startup Snapshot runtime.

use kitesurf_core::DomHandle;
use snowkite_state::StorageKind;

use crate::error::EvalError;
use crate::fetch::{FetchRequest, FetchResponse};
use crate::host_contract::{RuntimeHook, BOOTSTRAP_HOOK};
use crate::isolate::JsRuntime;

/// A single mutation recorded from JS `localStorage` / `sessionStorage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsStorageOp {
    Set {
        kind: StorageKind,
        key: String,
        value: String,
    },
    Remove {
        kind: StorageKind,
        key: String,
    },
    Clear {
        kind: StorageKind,
    },
}

/// Typed document lifecycle event emitted from `dom-shim` (e.g. `document.close()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageLifecycleEvent {
    DomContentLoaded,
    Load,
}

impl PageLifecycleEvent {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DomContentLoaded => "DOMContentLoaded",
            Self::Load => "load",
        }
    }
}

/// Options passed to Kitesurf's `buildDocument(core, opts)` and Web Storage bootstrap.
#[derive(Debug, Clone, Default)]
pub struct DomShimOptions {
    pub page_url: String,
    pub initial_cookie_string: String,
    pub initial_local_storage: Vec<(String, String)>,
    pub initial_session_storage: Vec<(String, String)>,
}

impl DomShimOptions {
    pub fn for_url(page_url: impl Into<String>) -> Self {
        Self {
            page_url: page_url.into(),
            ..Self::default()
        }
    }
}

impl JsRuntime {
    /// Create a fresh stateless V8 isolate from the build-time `dom-shim`
    /// Startup Snapshot and wire `document` / `window` using `dom.base_url()`.
    pub fn with_dom_shim(dom: DomHandle) -> Result<Self, EvalError> {
        let opts = DomShimOptions::for_url(dom.base_url());
        Self::with_dom_shim_options(dom, &opts)
    }

    /// Create a fresh stateless V8 isolate from the build-time `dom-shim`
    /// Startup Snapshot with explicit [`DomShimOptions`].
    pub fn with_dom_shim_options(dom: DomHandle, opts: &DomShimOptions) -> Result<Self, EvalError> {
        let mut rt = Self::from_dom_shim_snapshot_raw(dom);
        rt.bootstrap_dom_shim(
            BOOTSTRAP_HOOK,
            &[
                ("pageUrl", &opts.page_url),
                ("initialCookieString", &opts.initial_cookie_string),
            ],
            &[
                ("initialLocalStorage", &opts.initial_local_storage),
                ("initialSessionStorage", &opts.initial_session_storage),
            ],
        )?;
        Ok(rt)
    }

    /// Drain raw `document.cookie = "..."` writes queued by page scripts.
    pub fn drain_cookie_writes(&mut self) -> Result<Vec<String>, EvalError> {
        self.call_hook_string_vec(RuntimeHook::DrainCookieWrites)
    }

    /// Replace the script-visible `document.cookie` snapshot inside `dom-shim`.
    pub fn set_cookie_string(&mut self, cookie_string: &str) -> Result<(), EvalError> {
        self.call_hook_with_string(RuntimeHook::SetCookieString, cookie_string)
    }

    /// Drain Web Storage mutations recorded from `localStorage` / `sessionStorage`.
    pub fn drain_storage_ops(&mut self) -> Result<Vec<JsStorageOp>, EvalError> {
        let raw_ops = self.call_hook_string_tuples(RuntimeHook::DrainStorageOps)?;
        let mut ops = Vec::with_capacity(raw_ops.len());
        for [area_str, op_str, key, value] in raw_ops {
            let kind = match area_str.as_str() {
                "local" => StorageKind::Local,
                "session" => StorageKind::Session,
                _ => continue,
            };
            match op_str.as_str() {
                "set" => ops.push(JsStorageOp::Set { kind, key, value }),
                "remove" => ops.push(JsStorageOp::Remove { kind, key }),
                "clear" => ops.push(JsStorageOp::Clear { kind }),
                _ => {}
            }
        }
        Ok(ops)
    }
    /// Return the remaining delay in milliseconds until the earliest pending timer,
    /// or `None` if idle (pure Rust O(1) check, never enters V8).
    pub fn next_timer_delay_ms(&self) -> Option<u64> {
        self.timers().borrow().next_delay_ms()
    }

    /// Deterministically advance this runtime's virtual timer clock by `delta_ms`,
    /// firing due timers in HTML order (flushing V8 microtasks between each
    /// macrotask) up to `max_tasks` callbacks.
    pub fn advance_timers(&mut self, delta_ms: u64, max_tasks: usize) -> Result<usize, EvalError> {
        let timers = self.timers().clone();
        crate::timers::advance(&timers, delta_ms, max_tasks, |due| {
            self.call_hook_invoke_timer(due.id, due.keep_callback)
        })
    }

    /// Return `true` if page scripts have queued at least one un-drained `fetch()` request
    /// (pure Rust O(1) check, never enters V8).
    pub fn has_pending_fetches(&self) -> bool {
        self.fetches().borrow().has_pending()
    }

    /// Drain all outbound `fetch()` requests queued by page scripts in FIFO order.
    pub fn drain_fetch_requests(&self) -> Vec<FetchRequest> {
        self.fetches().borrow_mut().drain_pending()
    }

    /// Resolve a pending `fetch()` promise with `response` and flush V8 microtasks.
    pub fn resolve_fetch(&mut self, id: u32, response: FetchResponse) -> Result<(), EvalError> {
        self.call_hook_resolve_fetch(id, response)
    }

    /// Reject a pending `fetch()` promise with a `TypeError(error)` and flush V8 microtasks.
    pub fn reject_fetch(&mut self, id: u32, error: &str) -> Result<(), EvalError> {
        self.call_hook_reject_fetch(id, error)
    }

    /// Drain all `console.*` messages emitted by page scripts in FIFO order.
    pub fn drain_console_messages(&self) -> Vec<crate::console::ConsoleMessage> {
        self.console().borrow_mut().drain()
    }

    /// Drain document lifecycle events recorded by `dom-shim` (e.g. `document.close()`).
    pub fn drain_lifecycle_events(&mut self) -> Result<Vec<PageLifecycleEvent>, EvalError> {
        let raw = self.call_hook_string_vec(RuntimeHook::DrainLifecycleEvents)?;
        let mut events = Vec::with_capacity(raw.len());
        for name in raw {
            match name.as_str() {
                "DOMContentLoaded" => events.push(PageLifecycleEvent::DomContentLoaded),
                "load" => events.push(PageLifecycleEvent::Load),
                _ => {}
            }
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use crate::{DomHandle, JsRuntime};

    #[test]
    fn dom_shim_snapshot_runs_real_browser_dom_apis() {
        let dom = DomHandle::new(
            r#"<!doctype html><html><head><title>Snowkite DOM</title></head><body><div id="app" class="root"><p class="item">One</p></div></body></html>"#,
            "https://snowkite.example/demo",
        );

        let mut rt = JsRuntime::with_dom_shim(dom).expect("with_dom_shim should succeed");

        // Internal bootstrap hooks must not leak to page scripts.
        assert_eq!(
            rt.eval_to_string(
                "typeof globalThis.__ksCore + '|' + typeof globalThis.__snowkiteBootstrapDom"
            )
            .unwrap(),
            "undefined|undefined"
        );

        // Standard DOM reads, queries, mutations, events, and MutationObserver.
        let summary = rt
            .eval_to_string(
                r##"
                const app = document.querySelector("#app");
                let observed = 0;
                const mo = new MutationObserver((records) => {
                    observed += records.length;
                });
                mo.observe(app, { childList: true, attributes: true });

                const btn = document.createElement("button");
                btn.setAttribute("id", "go");
                btn.textContent = "Click me";
                let clicks = 0;
                btn.addEventListener("click", () => { clicks += 1; });
                app.appendChild(btn);
                btn.dispatchEvent(new Event("click"));

                const records = mo.takeRecords();
                observed += records.length;
                mo.disconnect();

                [
                    document.title,
                    document.querySelectorAll("#app > *").length,
                    document.getElementById("go").textContent,
                    clicks,
                    observed > 0,
                ].join("|");
                "##,
            )
            .unwrap();

        assert_eq!(summary, "Snowkite DOM|2|Click me|1|true");

        let go_id = rt.dom().get_element_by_id("go");
        assert!(go_id >= 0);
        assert_eq!(
            rt.dom().outer_html(go_id as u32),
            r#"<button id="go">Click me</button>"#
        );
    }

    #[test]
    fn dom_shim_timers_respect_delay_order_clear_intervals_and_microtasks() {
        let dom = DomHandle::new("<html><body></body></html>", "https://timers.test/");
        let mut rt = JsRuntime::with_dom_shim(dom).unwrap();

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

        assert_eq!(rt.next_timer_delay_ms(), Some(0));
        let fired = rt.advance_timers(50, 100).unwrap();
        assert_eq!(fired, 5);
        assert_eq!(rt.next_timer_delay_ms(), None);
        assert_eq!(
            rt.eval_to_string("events.join('|')").unwrap(),
            "t1|micro-after-t1|t2|iv-1|iv-2|late"
        );
    }

    #[test]
    fn dom_shim_fetch_queues_requests_and_settles_responses_and_errors() {
        let dom = DomHandle::new(
            "<html><body></body></html>",
            "https://api.test/app/index.html",
        );
        let mut rt = JsRuntime::with_dom_shim(dom).unwrap();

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

        // Request 1: relative URL resolved against pageUrl
        assert_eq!(reqs[0].url, "https://api.test/v1/items");
        assert_eq!(reqs[0].method, "GET");
        assert_eq!(reqs[0].body, None);
        assert!(reqs[0].headers.contains(&("x-custom".into(), "abc".into())));
        assert!(reqs[0]
            .headers
            .contains(&("accept".into(), "application/json".into())));

        // Request 2: POST with binary Uint8Array body
        assert_eq!(reqs[1].url, "https://api.test/upload");
        assert_eq!(reqs[1].method, "POST");
        assert_eq!(reqs[1].body.as_deref(), Some(&[1u8, 2, 3, 4][..]));

        // Request 3: relative root path
        assert_eq!(reqs[2].url, "https://api.test/fail");

        // Settle all three requests from Rust.
        rt.resolve_fetch(
            reqs[0].id,
            crate::FetchResponse {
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

        rt.resolve_fetch(
            reqs[1].id,
            crate::FetchResponse {
                status: 201,
                status_text: "Created".into(),
                url: "https://api.test/upload".into(),
                headers: vec![],
                body: vec![9, 8, 7],
            },
        )
        .unwrap();

        rt.reject_fetch(reqs[2].id, "network unreachable").unwrap();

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
        let dom = DomHandle::new("<html><body></body></html>", "https://headers.test/");
        let mut rt = JsRuntime::with_dom_shim(dom).unwrap();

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
    fn dom_shim_window_globals_expose_self_location_navigator_and_base64() {
        let dom = DomHandle::new(
            "<html><body></body></html>",
            "https://app.example:8443/path/page.html?q=1#sec",
        );
        let mut rt = JsRuntime::with_dom_shim(dom).unwrap();

        let out = rt
            .eval_to_string(
                r#"
                let btoaErr = "";
                try { btoa("あ"); } catch (e) { btoaErr = e.name; }
                let atobErr = "";
                try { atob("!!!"); } catch (e) { atobErr = e.name; }
                console.log("smoke");
                [
                    self === globalThis,
                    top === globalThis,
                    parent === globalThis,
                    location.origin,
                    location.pathname,
                    location.search,
                    location.hash,
                    document.location === location,
                    navigator.webdriver,
                    navigator.userAgent.includes("Mozilla"),
                    btoa("Snowkite!"),
                    atob("U25vd2tpdGUh"),
                    btoaErr,
                    atobErr,
                ].join("|");
                "#,
            )
            .unwrap();

        assert_eq!(
            out,
            "true|true|true|https://app.example:8443|/path/page.html|?q=1|#sec|true|true|true|U25vd2tpdGUh|Snowkite!|InvalidCharacterError|InvalidCharacterError"
        );
    }
}
