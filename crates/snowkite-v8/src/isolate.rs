use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Once;

use kitesurf_core::DomHandle;

use crate::bridge;

static V8_INIT: Once = Once::new();

/// Initialize the global V8 platform once per process.
pub fn init_v8() {
    V8_INIT.call_once(|| {
        let platform = v8::new_default_platform(0, false).make_shared();
        v8::V8::initialize_platform(platform);
        v8::V8::initialize();
    });
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalError {
    pub message: String,
    pub stack: Option<String>,
}

impl std::fmt::Display for EvalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.stack {
            Some(stack) if !stack.is_empty() => f.write_str(stack),
            _ => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for EvalError {}

#[derive(Clone, Default)]
struct UnhandledRejections(Rc<RefCell<Vec<(i32, String)>>>);

/// One stateless V8 isolate bound to a `kitesurf_core::DomHandle`.
///
/// Field declaration order matters: Rust drops fields top-to-bottom, so
/// `context` MUST be declared before `isolate` to ensure the `v8::Global`
/// handle is released while the owning `v8::OwnedIsolate` is still alive.
pub struct JsRuntime {
    context: v8::Global<v8::Context>,
    dom: Rc<DomHandle>,
    unhandled_rejections: UnhandledRejections,
    isolate: v8::OwnedIsolate,
}

impl JsRuntime {
    /// Create a fresh stateless V8 isolate and bind `dom` onto `globalThis.__ksCore`.
    pub fn new(dom: DomHandle) -> Self {
        Self::build(dom, v8::CreateParams::default())
    }

    /// Create a fresh stateless V8 isolate from a pure-JS Startup Snapshot
    /// (created by [`crate::create_js_snapshot`]) and bind `dom` onto
    /// `globalThis.__ksCore`.
    pub fn from_snapshot(dom: DomHandle, snapshot: impl Into<Cow<'static, [u8]>>) -> Self {
        let params = v8::CreateParams::default().snapshot_blob(v8::StartupData::from(snapshot));
        Self::build(dom, params)
    }

    /// Create a fresh stateless V8 isolate from a `dom-shim` Startup Snapshot
    /// and wire `document` / `window` by injecting the native `DomHandle`
    /// bridge directly into `buildDocument(core, opts)`.
    ///
    /// Neither `__ksCore` nor `__snowkiteBootstrapDom` remains on `globalThis`.
    pub fn with_dom_shim(
        dom: DomHandle,
        dom_shim_snapshot: impl Into<Cow<'static, [u8]>>,
    ) -> Result<Self, EvalError> {
        init_v8();

        let page_url = dom.base_url();
        let dom = Rc::new(dom);
        let unhandled_rejections = UnhandledRejections::default();

        let params =
            v8::CreateParams::default().snapshot_blob(v8::StartupData::from(dom_shim_snapshot));
        let mut isolate = v8::Isolate::new(params);
        isolate.set_capture_stack_trace_for_uncaught_exceptions(true, 10);
        isolate.set_promise_reject_callback(promise_reject_callback);
        isolate.set_slot(Rc::clone(&dom));
        isolate.set_slot(unhandled_rejections.clone());

        let context = {
            v8::scope!(let handle_scope, &mut isolate);
            let context = v8::Context::new(handle_scope, Default::default());
            {
                let scope = &mut v8::ContextScope::new(handle_scope, context);
                v8::tc_scope!(let try_catch, scope);

                let global = context.global(try_catch);
                let hook_key = v8::String::new(try_catch, "__snowkiteBootstrapDom").unwrap();
                let hook_val = global
                    .get(try_catch, hook_key.into())
                    .ok_or_else(|| EvalError {
                        message: "missing __snowkiteBootstrapDom in dom-shim snapshot".into(),
                        stack: None,
                    })?;
                let bootstrap =
                    v8::Local::<v8::Function>::try_from(hook_val).map_err(|_| EvalError {
                        message: "__snowkiteBootstrapDom is not a function".into(),
                        stack: None,
                    })?;
                global.delete(try_catch, hook_key.into());

                let core_obj = bridge::create_core_object(try_catch);
                let opts = v8::Object::new(try_catch);
                let url_key = v8::String::new(try_catch, "pageUrl").unwrap();
                let url_val = v8::String::new(try_catch, &page_url).unwrap();
                opts.set(try_catch, url_key.into(), url_val.into());
                let cookie_key = v8::String::new(try_catch, "initialCookieString").unwrap();
                let cookie_val = v8::String::new(try_catch, "").unwrap();
                opts.set(try_catch, cookie_key.into(), cookie_val.into());

                if bootstrap
                    .call(try_catch, global.into(), &[core_obj.into(), opts.into()])
                    .is_none()
                {
                    return Err(extract_exception(try_catch));
                }
                try_catch.perform_microtask_checkpoint();
            }
            v8::Global::new(handle_scope, context)
        };

        Ok(Self {
            context,
            dom,
            unhandled_rejections,
            isolate,
        })
    }

    fn build(dom: DomHandle, params: v8::CreateParams) -> Self {
        init_v8();

        let dom = Rc::new(dom);
        let unhandled_rejections = UnhandledRejections::default();

        let mut isolate = v8::Isolate::new(params);
        isolate.set_capture_stack_trace_for_uncaught_exceptions(true, 10);
        isolate.set_promise_reject_callback(promise_reject_callback);
        isolate.set_slot(Rc::clone(&dom));
        isolate.set_slot(unhandled_rejections.clone());

        let context = {
            v8::scope!(let handle_scope, &mut isolate);
            let context = v8::Context::new(handle_scope, Default::default());
            let scope = &mut v8::ContextScope::new(handle_scope, context);
            bridge::install_core_bridge(scope);
            v8::Global::new(scope, context)
        };

        Self {
            context,
            dom,
            unhandled_rejections,
            isolate,
        }
    }

    /// Borrow the underlying `kitesurf_core::DomHandle`.
    pub fn dom(&self) -> &DomHandle {
        &self.dom
    }

    /// Drain and return all unhandled Promise rejection messages recorded so far.
    pub fn take_unhandled_rejections(&self) -> Vec<String> {
        self.unhandled_rejections
            .0
            .borrow_mut()
            .drain(..)
            .map(|(_, msg)| msg)
            .collect()
    }

    /// Evaluate a classic JavaScript script and return its stringified result.
    pub fn eval_to_string(&mut self, source: &str) -> Result<String, EvalError> {
        v8::scope!(let handle_scope, &mut self.isolate);
        let context = v8::Local::new(handle_scope, &self.context);
        let scope = &mut v8::ContextScope::new(handle_scope, context);
        v8::tc_scope!(let try_catch, scope);

        let code = v8::String::new(try_catch, source).ok_or_else(|| EvalError {
            message: "failed to allocate V8 source string".into(),
            stack: None,
        })?;

        let Some(script) = v8::Script::compile(try_catch, code, None) else {
            return Err(extract_exception(try_catch));
        };

        let Some(result) = script.run(try_catch) else {
            return Err(extract_exception(try_catch));
        };

        try_catch.perform_microtask_checkpoint();

        let text = result
            .to_string(try_catch)
            .map(|s| s.to_rust_string_lossy(try_catch))
            .unwrap_or_default();
        Ok(text)
    }
}

extern "C" fn promise_reject_callback(message: v8::PromiseRejectMessage<'_>) {
    v8::callback_scope!(unsafe scope, &message);

    let Some(rejections) = scope.get_slot::<UnhandledRejections>().cloned() else {
        return;
    };

    let promise_hash = message.get_promise().get_identity_hash().get();
    match message.get_event() {
        v8::PromiseRejectEvent::PromiseRejectWithNoHandler => {
            let reason = message
                .get_value()
                .and_then(|v| v.to_string(scope))
                .map(|s| s.to_rust_string_lossy(scope))
                .unwrap_or_else(|| "unhandled promise rejection".into());
            rejections.0.borrow_mut().push((promise_hash, reason));
        }
        v8::PromiseRejectEvent::PromiseHandlerAddedAfterReject => {
            rejections
                .0
                .borrow_mut()
                .retain(|(hash, _)| *hash != promise_hash);
        }
        _ => {}
    }
}

pub(crate) fn extract_exception(
    try_catch: &mut v8::PinnedRef<'_, v8::TryCatch<'_, '_, v8::HandleScope<'_>>>,
) -> EvalError {
    let message = try_catch
        .exception()
        .and_then(|e| e.to_string(try_catch))
        .map(|s| s.to_rust_string_lossy(try_catch))
        .unwrap_or_else(|| "unknown V8 exception".into());
    let stack = try_catch
        .stack_trace()
        .and_then(|s| s.to_string(try_catch))
        .map(|s| s.to_rust_string_lossy(try_catch));
    EvalError { message, stack }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::create_js_snapshot;

    #[test]
    fn eval_basic_js() {
        let dom = DomHandle::new("<html><body>hello</body></html>", "https://example.com/");
        let mut rt = JsRuntime::new(dom);
        assert_eq!(rt.eval_to_string("1 + 2").unwrap(), "3");
    }

    #[test]
    fn bridge_reads_and_mutates_kitesurf_dom() {
        let dom = DomHandle::new(
            "<html><head><title>Snowkite</title></head><body><div id=\"app\">Hello</div></body></html>",
            "https://example.com/",
        );
        let mut rt = JsRuntime::new(dom);

        let title = rt.eval_to_string("__ksCore.title()").unwrap();
        assert_eq!(title, "Snowkite");

        let base = rt.eval_to_string("__ksCore.baseUrl()").unwrap();
        assert_eq!(base, "https://example.com/");

        let html = rt
            .eval_to_string(
                r#"
                const app = __ksCore.getElementById("app");
                __ksCore.setAttribute(app, "data-ready", "true");
                const span = __ksCore.createElement("span");
                const txt = __ksCore.createTextNode(" World");
                __ksCore.appendChildNode(span, txt);
                __ksCore.appendChildNode(app, span);
                __ksCore.outerHtml(app);
                "#,
            )
            .unwrap();

        assert_eq!(
            html,
            r#"<div id="app" data-ready="true">Hello<span> World</span></div>"#
        );

        // Verify the mutation is reflected directly in Rust's DomHandle.
        let app_id = rt.dom().get_element_by_id("app");
        assert!(app_id >= 0);
        assert_eq!(
            rt.dom().outer_html(app_id as u32),
            r#"<div id="app" data-ready="true">Hello<span> World</span></div>"#
        );
    }

    #[test]
    fn eval_syntax_error_returns_err() {
        let dom = DomHandle::new("<html><body></body></html>", "https://example.com/");
        let mut rt = JsRuntime::new(dom);
        let err = rt.eval_to_string("function (").unwrap_err();
        assert!(
            err.message.contains("SyntaxError"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn eval_runtime_exception_recovers_cleanly() {
        let dom = DomHandle::new("<html><body></body></html>", "https://example.com/");
        let mut rt = JsRuntime::new(dom);
        let err = rt
            .eval_to_string("throw new TypeError('boom')")
            .unwrap_err();
        assert!(
            err.message.contains("TypeError: boom"),
            "unexpected error: {err}"
        );
        // Isolate remains usable after an uncaught JS exception.
        assert_eq!(rt.eval_to_string("1 + 1").unwrap(), "2");
    }

    #[test]
    fn eval_runtime_exception_captures_stack_trace() {
        let dom = DomHandle::new("<html><body></body></html>", "https://example.com/");
        let mut rt = JsRuntime::new(dom);
        let err = rt
            .eval_to_string(
                r#"
                function innerBoom() { throw new Error("nested boom"); }
                function outerCaller() { innerBoom(); }
                outerCaller();
                "#,
            )
            .unwrap_err();
        assert!(
            err.message.contains("Error: nested boom"),
            "unexpected message: {}",
            err.message
        );
        let stack = err.stack.expect("expected stack trace to be captured");
        assert!(
            stack.contains("innerBoom") && stack.contains("outerCaller"),
            "expected function names in stack trace, got:\n{stack}"
        );
    }

    #[test]
    fn unhandled_promise_rejection_is_recorded() {
        let dom = DomHandle::new("<html><body></body></html>", "https://example.com/");
        let mut rt = JsRuntime::new(dom);

        rt.eval_to_string("Promise.reject(new Error('async boom')); 'ok'")
            .unwrap();

        let rejections = rt.take_unhandled_rejections();
        assert_eq!(rejections.len(), 1);
        assert!(
            rejections[0].contains("Error: async boom"),
            "unexpected rejection: {:?}",
            rejections
        );
        // Draining clears the buffer.
        assert!(rt.take_unhandled_rejections().is_empty());
    }

    #[test]
    fn handled_promise_rejection_is_not_recorded() {
        let dom = DomHandle::new("<html><body></body></html>", "https://example.com/");
        let mut rt = JsRuntime::new(dom);

        rt.eval_to_string("Promise.reject(new Error('caught')).catch(() => {}); 'ok'")
            .unwrap();

        assert!(rt.take_unhandled_rejections().is_empty());
    }

    #[test]
    fn isolates_are_stateless_and_isolated() {
        // Sequential sessions on the same thread: drop rt_a before creating rt_b.
        {
            let mut rt_a = JsRuntime::new(DomHandle::new("<p>A</p>", "https://a.example/"));
            rt_a.eval_to_string("globalThis.shared = 42").unwrap();
            assert_eq!(rt_a.eval_to_string("globalThis.shared").unwrap(), "42");
            assert_eq!(
                rt_a.eval_to_string("__ksCore.baseUrl()").unwrap(),
                "https://a.example/"
            );
        }
        {
            let mut rt_b = JsRuntime::new(DomHandle::new("<p>B</p>", "https://b.example/"));
            assert_eq!(
                rt_b.eval_to_string("typeof globalThis.shared").unwrap(),
                "undefined"
            );
            assert_eq!(
                rt_b.eval_to_string("__ksCore.baseUrl()").unwrap(),
                "https://b.example/"
            );
        }

        // Concurrent sessions on separate threads.
        let t1 = std::thread::spawn(|| {
            let mut rt = JsRuntime::new(DomHandle::new("<p>T1</p>", "https://t1.example/"));
            rt.eval_to_string("globalThis.tag = 't1'; __ksCore.baseUrl() + '|' + globalThis.tag")
                .unwrap()
        });
        let t2 = std::thread::spawn(|| {
            let mut rt = JsRuntime::new(DomHandle::new("<p>T2</p>", "https://t2.example/"));
            rt.eval_to_string("typeof globalThis.tag + '|' + __ksCore.baseUrl()")
                .unwrap()
        });
        assert_eq!(t1.join().unwrap(), "https://t1.example/|t1");
        assert_eq!(t2.join().unwrap(), "undefined|https://t2.example/");
    }

    #[test]
    fn bridge_remove_and_text_methods() {
        let dom = DomHandle::new(
            r#"<div id="box" data-tmp="1"><p id="child">old</p></div>"#,
            "https://example.com/",
        );
        let mut rt = JsRuntime::new(dom);

        let inner = rt
            .eval_to_string(
                r#"
                const box = __ksCore.getElementById("box");
                const child = __ksCore.getElementById("child");
                __ksCore.removeAttribute(box, "data-tmp");
                __ksCore.setNodeText(child, "updated");
                const beforeRemove = __ksCore.innerHtml(box);
                __ksCore.removeNode(child);
                beforeRemove + "|" + __ksCore.outerHtml(box);
                "#,
            )
            .unwrap();

        assert_eq!(inner, r#"<p id="child">updated</p>|<div id="box"></div>"#);
    }

    #[test]
    fn startup_snapshot_boots_pure_js_and_binds_dom_bridge() {
        // Pure-JS shim baked into a V8 Startup Snapshot (mirrors how dom-shim's
        // buildDocument(core) will be snapshotted without ExternalReferences).
        let snapshot = create_js_snapshot(
            r#"
            globalThis.buildMiniDoc = function buildMiniDoc(core) {
                return {
                    summary() {
                        return core.title() + "@" + core.baseUrl();
                    },
                };
            };
            "#,
        )
        .expect("snapshot creation should succeed");
        assert!(!snapshot.is_empty());

        {
            let dom = DomHandle::new(
                "<html><head><title>SnapA</title></head><body></body></html>",
                "https://snap-a.example/",
            );
            let mut rt = JsRuntime::from_snapshot(dom, snapshot.clone());
            let out = rt
                .eval_to_string("globalThis.buildMiniDoc(__ksCore).summary()")
                .unwrap();
            assert_eq!(out, "SnapA@https://snap-a.example/");
        }
        {
            let dom = DomHandle::new(
                "<html><head><title>SnapB</title></head><body></body></html>",
                "https://snap-b.example/",
            );
            let mut rt = JsRuntime::from_snapshot(dom, snapshot);
            let out = rt
                .eval_to_string("globalThis.buildMiniDoc(__ksCore).summary()")
                .unwrap();
            assert_eq!(out, "SnapB@https://snap-b.example/");
        }
    }

    #[test]
    fn create_js_snapshot_syntax_error_returns_err() {
        let err = create_js_snapshot("const broken = ;").unwrap_err();
        assert!(
            err.message.contains("SyntaxError"),
            "unexpected error: {err}"
        );
    }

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

        // Verify mutations made via standard DOM APIs are reflected in Rust's DomHandle.
        let go_id = rt.dom().get_element_by_id("go");
        assert!(go_id >= 0);
        assert_eq!(
            rt.dom().outer_html(go_id as u32),
            r#"<button id="go">Click me</button>"#
        );
    }
}
