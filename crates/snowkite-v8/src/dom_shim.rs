//! Kitesurf `dom-shim` bootstrap wiring over a V8 Startup Snapshot runtime.

use std::borrow::Cow;

use kitesurf_core::DomHandle;

use crate::error::EvalError;
use crate::isolate::JsRuntime;

const BOOTSTRAP_HOOK: &str = "__snowkiteBootstrapDom";

/// Which Web Storage area a JS mutation targeted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsStorageArea {
    Local,
    Session,
}

/// A single mutation recorded from JS `localStorage` / `sessionStorage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsStorageOp {
    Set {
        area: JsStorageArea,
        key: String,
        value: String,
    },
    Remove {
        area: JsStorageArea,
        key: String,
    },
    Clear {
        area: JsStorageArea,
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
    /// Create a fresh stateless V8 isolate from a `dom-shim` Startup Snapshot
    /// and wire `document` / `window` using `dom.base_url()`.
    pub fn with_dom_shim(
        dom: DomHandle,
        dom_shim_snapshot: impl Into<Cow<'static, [u8]>>,
    ) -> Result<Self, EvalError> {
        let opts = DomShimOptions::for_url(dom.base_url());
        Self::with_dom_shim_options(dom, dom_shim_snapshot, &opts)
    }

    /// Create a fresh stateless V8 isolate from a `dom-shim` Startup Snapshot
    /// with explicit [`DomShimOptions`].
    pub fn with_dom_shim_options(
        dom: DomHandle,
        dom_shim_snapshot: impl Into<Cow<'static, [u8]>>,
        opts: &DomShimOptions,
    ) -> Result<Self, EvalError> {
        let mut rt = Self::from_snapshot_raw(dom, dom_shim_snapshot);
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
            let area = match area_str.as_str() {
                "local" => JsStorageArea::Local,
                "session" => JsStorageArea::Session,
                _ => continue,
            };
            match op_str.as_str() {
                "set" => ops.push(JsStorageOp::Set { area, key, value }),
                "remove" => ops.push(JsStorageOp::Remove { area, key }),
                "clear" => ops.push(JsStorageOp::Clear { area }),
                _ => {}
            }
        }
        Ok(ops)
    }
}

#[cfg(test)]
mod tests {
    use crate::{create_js_snapshot, DomHandle, JsRuntime};

    #[test]
    fn dom_shim_snapshot_runs_real_browser_dom_apis() {
        let bundle_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../js/dom-shim-bundle/dist/dom-shim.bundle.js");
        let bundle_js = std::fs::read_to_string(&bundle_path).unwrap_or_else(|e| {
            panic!(
                "missing dom-shim bundle at {} ({e}); run `pnpm --dir js/dom-shim-bundle run build`",
                bundle_path.display()
            )
        });

        let snapshot = create_js_snapshot(&bundle_js).expect("dom-shim snapshot should succeed");
        let dom = DomHandle::new(
            r#"<!doctype html><html><head><title>Snowkite DOM</title></head><body><div id="app" class="root"><p class="item">One</p></div></body></html>"#,
            "https://snowkite.example/demo",
        );

        let mut rt = JsRuntime::with_dom_shim(dom, snapshot).expect("with_dom_shim should succeed");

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
}
