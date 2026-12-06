//! Kitesurf `dom-shim` bootstrap wiring over a V8 Startup Snapshot runtime.

use kitesurf_core::DomHandle;
use snowkite_state::StorageKind;

use crate::error::EvalError;
use crate::isolate::JsRuntime;

const BOOTSTRAP_HOOK: &str = "__snowkiteBootstrapDom";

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
        self.call_hook_string_vec("drainCookieWrites")
    }

    /// Replace the script-visible `document.cookie` snapshot inside `dom-shim`.
    pub fn set_cookie_string(&mut self, cookie_string: &str) -> Result<(), EvalError> {
        self.call_hook_with_string("setCookieString", cookie_string)
    }

    /// Drain Web Storage mutations recorded from `localStorage` / `sessionStorage`.
    pub fn drain_storage_ops(&mut self) -> Result<Vec<JsStorageOp>, EvalError> {
        let raw_ops = self.call_hook_string_tuples("drainStorageOps")?;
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
        self.timers().borrow_mut().next_delay_ms()
    }

    /// Deterministically advance this runtime's virtual timer clock by `delta_ms`,
    /// firing due timers in HTML order (flushing V8 microtasks between each
    /// macrotask) up to `max_tasks` callbacks.
    pub fn advance_timers(&mut self, delta_ms: u64, max_tasks: usize) -> Result<usize, EvalError> {
        let timers = self.timers().clone();
        let end_ms = timers.borrow().clock_ms().saturating_add(delta_ms);
        let mut fired = 0;

        while fired < max_tasks {
            let due = {
                let mut q = timers.borrow_mut();
                let Some(delay) = q.next_delay_ms() else {
                    break;
                };
                let next_due = q.clock_ms().saturating_add(delay);
                if next_due > end_ms {
                    break;
                }
                q.set_clock_ms(next_due);
                q.pop_next_due()
            };
            let Some(due) = due else {
                break;
            };
            let _nesting = crate::timers::NestingGuard::enter(&timers, due.nesting);
            self.call_hook_invoke_timer(due.id, due.keep_callback)?;
            fired += 1;
        }

        timers.borrow_mut().set_clock_ms(end_ms);
        Ok(fired)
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
}
