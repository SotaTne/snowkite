//! V8 platform initialization, RAII isolate/context ownership, and scoped execution.

use std::borrow::Cow;
use std::rc::Rc;
use std::sync::Once;

use kitesurf_core::DomHandle;

use crate::bridge;
use crate::error::{extract_exception, promise_reject_callback, EvalError, UnhandledRejections};

static V8_INIT: Once = Once::new();

/// Initialize the global V8 platform once per process.
pub fn init_v8() {
    V8_INIT.call_once(|| {
        let platform = v8::new_default_platform(0, false).make_shared();
        v8::V8::initialize_platform(platform);
        v8::V8::initialize();
    });
}

/// Owns a `v8::OwnedIsolate` and its `v8::Global<v8::Context>` with guaranteed
/// drop ordering: `context` MUST be declared before `isolate` so the global
/// handle is released while its owning isolate is still alive.
struct V8Context {
    context: v8::Global<v8::Context>,
    isolate: v8::OwnedIsolate,
}

impl V8Context {
    fn new(mut isolate: v8::OwnedIsolate) -> Self {
        let context = {
            v8::scope!(let handle_scope, &mut isolate);
            let context = v8::Context::new(handle_scope, Default::default());
            v8::Global::new(handle_scope, context)
        };
        Self { context, isolate }
    }
}

/// One stateless V8 isolate bound to a `kitesurf_core::DomHandle`.
pub struct JsRuntime {
    v8: V8Context,
    dom: Rc<DomHandle>,
    unhandled_rejections: UnhandledRejections,
}

impl JsRuntime {
    /// Create a fresh stateless V8 isolate and bind `dom` onto `globalThis.__ksCore`.
    pub fn new(dom: DomHandle) -> Self {
        let mut rt = Self::create_raw(dom, v8::CreateParams::default());
        rt.install_global_core_bridge();
        rt
    }

    /// Create a fresh stateless V8 isolate from a pure-JS Startup Snapshot
    /// (created by [`crate::create_js_snapshot`]) and bind `dom` onto
    /// `globalThis.__ksCore`.
    pub fn from_snapshot(dom: DomHandle, snapshot: impl Into<Cow<'static, [u8]>>) -> Self {
        let params = v8::CreateParams::default().snapshot_blob(v8::StartupData::from(snapshot));
        let mut rt = Self::create_raw(dom, params);
        rt.install_global_core_bridge();
        rt
    }

    pub(crate) fn from_snapshot_raw(
        dom: DomHandle,
        snapshot: impl Into<Cow<'static, [u8]>>,
    ) -> Self {
        let params = v8::CreateParams::default().snapshot_blob(v8::StartupData::from(snapshot));
        Self::create_raw(dom, params)
    }

    pub(crate) fn create_raw(dom: DomHandle, params: v8::CreateParams) -> Self {
        init_v8();

        let dom = Rc::new(dom);
        let unhandled_rejections = UnhandledRejections::default();

        let mut isolate = v8::Isolate::new(params);
        isolate.set_capture_stack_trace_for_uncaught_exceptions(true, 10);
        isolate.set_promise_reject_callback(promise_reject_callback);
        isolate.set_slot(Rc::clone(&dom));
        isolate.set_slot(unhandled_rejections.clone());

        Self {
            v8: V8Context::new(isolate),
            dom,
            unhandled_rejections,
        }
    }

    fn install_global_core_bridge(&mut self) {
        v8::scope!(let handle_scope, &mut self.v8.isolate);
        let context = v8::Local::new(handle_scope, &self.v8.context);
        let scope = &mut v8::ContextScope::new(handle_scope, context);
        bridge::install_core_bridge(scope);
    }

    /// Enter this runtime's V8 context inside a `TryCatch` scope, execute `f`,
    /// and flush microtasks on success.
    pub(crate) fn with_scope<T>(
        &mut self,
        f: impl FnOnce(
            &mut v8::PinnedRef<'_, v8::TryCatch<'_, '_, v8::HandleScope<'_>>>,
        ) -> Result<T, EvalError>,
    ) -> Result<T, EvalError> {
        v8::scope!(let handle_scope, &mut self.v8.isolate);
        let context = v8::Local::new(handle_scope, &self.v8.context);
        let scope = &mut v8::ContextScope::new(handle_scope, context);
        v8::tc_scope!(let try_catch, scope);

        let out = f(try_catch)?;
        try_catch.perform_microtask_checkpoint();
        Ok(out)
    }

    /// Invoke a global function `globalThis[fn_name](core, opts)` where `core`
    /// is the native `DomHandle` bridge object and `opts` is a plain JS object
    /// populated from `string_options`.
    pub(crate) fn call_global_with_core(
        &mut self,
        fn_name: &str,
        string_options: &[(&str, &str)],
    ) -> Result<(), EvalError> {
        self.with_scope(|tc| {
            let global = tc.get_current_context().global(tc);
            let key = v8::String::new(tc, fn_name)
                .ok_or_else(|| EvalError::message("failed to allocate global function key"))?;
            let val = global.get(tc, key.into()).ok_or_else(|| {
                EvalError::message(format!("missing global function `{fn_name}`"))
            })?;
            let func = v8::Local::<v8::Function>::try_from(val)
                .map_err(|_| EvalError::message(format!("`{fn_name}` is not a function")))?;

            let core_obj = bridge::create_core_object(tc);
            let js_opts = new_string_object(tc, string_options)?;

            if func
                .call(tc, global.into(), &[core_obj.into(), js_opts.into()])
                .is_none()
            {
                return Err(extract_exception(tc));
            }
            Ok(())
        })
    }

    /// Borrow the underlying `kitesurf_core::DomHandle`.
    pub fn dom(&self) -> &DomHandle {
        &self.dom
    }

    /// Drain and return all unhandled Promise rejection messages recorded so far.
    pub fn take_unhandled_rejections(&self) -> Vec<String> {
        self.unhandled_rejections.drain()
    }

    /// Evaluate a classic JavaScript script and return its stringified result.
    pub fn eval_to_string(&mut self, source: &str) -> Result<String, EvalError> {
        self.with_scope(|tc| {
            let code = v8::String::new(tc, source)
                .ok_or_else(|| EvalError::message("failed to allocate V8 source string"))?;
            let Some(script) = v8::Script::compile(tc, code, None) else {
                return Err(extract_exception(tc));
            };
            let Some(result) = script.run(tc) else {
                return Err(extract_exception(tc));
            };
            Ok(result
                .to_string(tc)
                .map(|s| s.to_rust_string_lossy(tc))
                .unwrap_or_default())
        })
    }
}

fn new_string_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entries: &[(&str, &str)],
) -> Result<v8::Local<'s, v8::Object>, EvalError> {
    let obj = v8::Object::new(scope);
    for &(key, value) in entries {
        let k = v8::String::new(scope, key)
            .ok_or_else(|| EvalError::message("failed to allocate V8 option key"))?;
        let v = v8::String::new(scope, value)
            .ok_or_else(|| EvalError::message("failed to allocate V8 option value"))?;
        obj.set(scope, k.into(), v.into());
    }
    Ok(obj)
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
}
