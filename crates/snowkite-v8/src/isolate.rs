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
}

impl std::fmt::Display for EvalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for EvalError {}

/// One stateless V8 isolate bound to a `kitesurf_core::DomHandle`.
pub struct JsRuntime {
    isolate: v8::OwnedIsolate,
    context: v8::Global<v8::Context>,
    dom: Rc<DomHandle>,
}

impl JsRuntime {
    /// Create a fresh stateless V8 isolate and bind `dom` onto `globalThis.__ksCore`.
    pub fn new(dom: DomHandle) -> Self {
        init_v8();

        let dom = Rc::new(dom);
        let mut isolate = v8::Isolate::new(v8::CreateParams::default());
        isolate.set_slot(Rc::clone(&dom));

        let context = {
            v8::scope!(let handle_scope, &mut isolate);
            let context = v8::Context::new(handle_scope, Default::default());
            let scope = &mut v8::ContextScope::new(handle_scope, context);
            bridge::install_core_bridge(scope);
            v8::Global::new(scope, context)
        };

        Self {
            isolate,
            context,
            dom,
        }
    }

    /// Borrow the underlying `kitesurf_core::DomHandle`.
    pub fn dom(&self) -> &DomHandle {
        &self.dom
    }

    /// Evaluate a classic JavaScript script and return its stringified result.
    pub fn eval_to_string(&mut self, source: &str) -> Result<String, EvalError> {
        v8::scope!(let handle_scope, &mut self.isolate);
        let context = v8::Local::new(handle_scope, &self.context);
        let scope = &mut v8::ContextScope::new(handle_scope, context);
        v8::tc_scope!(let try_catch, scope);

        let code = v8::String::new(try_catch, source).ok_or_else(|| EvalError {
            message: "failed to allocate V8 source string".into(),
        })?;

        let Some(script) = v8::Script::compile(try_catch, code, None) else {
            return Err(extract_exception(try_catch));
        };

        let Some(result) = script.run(try_catch) else {
            return Err(extract_exception(try_catch));
        };

        let text = result
            .to_string(try_catch)
            .map(|s| s.to_rust_string_lossy(try_catch))
            .unwrap_or_default();
        Ok(text)
    }
}

fn extract_exception(
    try_catch: &mut v8::PinnedRef<'_, v8::TryCatch<'_, '_, v8::HandleScope<'_>>>,
) -> EvalError {
    let message = try_catch
        .exception()
        .and_then(|e| e.to_string(try_catch))
        .map(|s| s.to_rust_string_lossy(try_catch))
        .unwrap_or_else(|| "unknown V8 exception".into());
    EvalError { message }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
