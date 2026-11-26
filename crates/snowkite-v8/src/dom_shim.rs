//! Kitesurf `dom-shim` bootstrap wiring over a V8 Startup Snapshot runtime.

use std::borrow::Cow;

use kitesurf_core::DomHandle;

use crate::bridge;
use crate::error::{extract_exception, EvalError};
use crate::isolate::JsRuntime;

const BOOTSTRAP_HOOK: &str = "__snowkiteBootstrapDom";

/// Options passed to Kitesurf's `buildDocument(core, opts)`.
#[derive(Debug, Clone, Default)]
pub struct DomShimOptions {
    pub page_url: String,
    pub initial_cookie_string: String,
}

impl DomShimOptions {
    pub fn for_url(page_url: impl Into<String>) -> Self {
        Self {
            page_url: page_url.into(),
            initial_cookie_string: String::new(),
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
        let params =
            v8::CreateParams::default().snapshot_blob(v8::StartupData::from(dom_shim_snapshot));
        let mut rt = Self::create_raw(dom, params);
        rt.with_scope(|tc| bootstrap_dom_shim(tc, opts))?;
        Ok(rt)
    }
}

fn bootstrap_dom_shim(
    tc: &mut v8::PinnedRef<'_, v8::TryCatch<'_, '_, v8::HandleScope<'_>>>,
    opts: &DomShimOptions,
) -> Result<(), EvalError> {
    let global = tc.get_current_context().global(tc);
    let hook_key = v8::String::new(tc, BOOTSTRAP_HOOK)
        .ok_or_else(|| EvalError::message("failed to allocate bootstrap hook key"))?;
    let hook_val = global.get(tc, hook_key.into()).ok_or_else(|| {
        EvalError::message(format!("missing {BOOTSTRAP_HOOK} in dom-shim snapshot"))
    })?;
    let bootstrap = v8::Local::<v8::Function>::try_from(hook_val)
        .map_err(|_| EvalError::message(format!("{BOOTSTRAP_HOOK} is not a function")))?;

    let core_obj = bridge::create_core_object(tc);
    let js_opts = build_js_options(tc, opts)?;

    if bootstrap
        .call(tc, global.into(), &[core_obj.into(), js_opts.into()])
        .is_none()
    {
        return Err(extract_exception(tc));
    }
    Ok(())
}

fn build_js_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    opts: &DomShimOptions,
) -> Result<v8::Local<'s, v8::Object>, EvalError> {
    let obj = v8::Object::new(scope);
    set_str_prop(scope, obj, "pageUrl", &opts.page_url)?;
    set_str_prop(
        scope,
        obj,
        "initialCookieString",
        &opts.initial_cookie_string,
    )?;
    Ok(obj)
}

fn set_str_prop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    key: &str,
    value: &str,
) -> Result<(), EvalError> {
    let k = v8::String::new(scope, key)
        .ok_or_else(|| EvalError::message("failed to allocate V8 option key"))?;
    let v = v8::String::new(scope, value)
        .ok_or_else(|| EvalError::message("failed to allocate V8 option value"))?;
    target.set(scope, k.into(), v.into());
    Ok(())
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
