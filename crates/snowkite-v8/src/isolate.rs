//! RAII V8 isolate/context ownership, scoped execution, and `dom-shim` bootstrap.

use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;

use kitesurf_core::DomHandle;

use crate::bridge;
use crate::dom_shim::hooks::{take_init_hooks, PageHookFunctions, PageHooks};
use crate::dom_shim::initialize::{decode_html, initialize_page};
use crate::dom_shim::InitialPageState;
use crate::error::{extract_exception, promise_reject_callback, EvalError, UnhandledRejections};
use crate::host_callbacks::HostCallbacksHandle;
use crate::snapshot::DOM_SHIM_SNAPSHOT;
use crate::snapshot_gate::SnapshotKey;
use crate::v8_context::V8Context;
use crate::value::{JsCallArg, JsValue};

/// One stateless V8 isolate bound to a `kitesurf_core::DomHandle`.
pub struct JsRuntime {
    // Drop all global handles before their V8 isolate.
    page_hooks: Option<PageHookFunctions>,
    remote_objects: HashMap<u64, v8::Global<v8::Value>>,
    v8: V8Context,
    dom: Rc<DomHandle>,
    unhandled_rejections: UnhandledRejections,
    next_object_id: u64,
}

impl JsRuntime {
    /// Create a fresh stateless V8 isolate and bind `dom` onto `globalThis.__ksCore`.
    pub fn new(dom: DomHandle, host: HostCallbacksHandle) -> Self {
        let mut rt = Self::create_raw(dom, v8::CreateParams::default(), SnapshotKey::Default, host);
        rt.install_global_core_bridge();
        rt
    }

    /// Create a fresh stateless V8 isolate from a pure-JS Startup Snapshot
    /// (created by [`crate::create_js_snapshot`]) and bind `dom` onto
    /// `globalThis.__ksCore`.
    pub fn from_snapshot(
        dom: DomHandle,
        snapshot: impl Into<Cow<'static, [u8]>>,
        host: HostCallbacksHandle,
    ) -> Self {
        let snapshot = snapshot.into();
        let key = SnapshotKey::from_bytes(&snapshot, DOM_SHIM_SNAPSHOT);
        let params = v8::CreateParams::default().snapshot_blob(v8::StartupData::from(snapshot));
        let mut rt = Self::create_raw(dom, params, key, host);
        rt.install_global_core_bridge();
        rt
    }

    /// Create a fresh stateless V8 isolate from the build-time `dom-shim`
    /// Startup Snapshot with explicit [`InitialPageState`] and a caller-supplied
    /// [`HostCallbacksHandle`].
    pub fn with_dom_shim(
        dom: DomHandle,
        initial_page_state: &InitialPageState,
        host: HostCallbacksHandle,
    ) -> Result<Self, EvalError> {
        let mut context = V8Context::from_dom_shim_snapshot();
        let init = take_init_hooks(&mut context)?;
        let mut runtime = Self::bind(context, dom, host);
        runtime.page_hooks = Some(initialize_page(
            &mut runtime.v8,
            init,
            initial_page_state,
            "UTF-8",
            None,
        )?);
        Ok(runtime)
    }

    /// Decode an HTTP document, then boot its DOM in the same V8 isolate.
    pub fn with_html_bytes(
        bytes: Vec<u8>,
        content_type: &str,
        state: &InitialPageState,
        host: HostCallbacksHandle,
    ) -> Result<(Self, String), EvalError> {
        let mut context = V8Context::from_dom_shim_snapshot();
        let init = take_init_hooks(&mut context)?;
        let document = decode_html(&mut context, &init, bytes, content_type)?;
        let dom = DomHandle::new(&document.html, &state.page_url);
        let mut runtime = Self::bind(context, dom, host);
        runtime.page_hooks = Some(initialize_page(
            &mut runtime.v8,
            init,
            state,
            &document.character_set,
            document.decoder_core,
        )?);
        Ok((runtime, document.html))
    }

    fn create_raw(
        dom: DomHandle,
        params: v8::CreateParams,
        key: SnapshotKey,
        host: HostCallbacksHandle,
    ) -> Self {
        Self::bind(V8Context::new(params, key), dom, host)
    }

    fn bind(mut v8: V8Context, dom: DomHandle, host: HostCallbacksHandle) -> Self {
        let dom = Rc::new(dom);
        let unhandled_rejections = UnhandledRejections::default();

        v8.isolate
            .set_capture_stack_trace_for_uncaught_exceptions(true, 10);
        v8.isolate
            .set_promise_reject_callback(promise_reject_callback);
        v8.isolate.set_slot(Rc::clone(&dom));
        v8.isolate.set_slot(unhandled_rejections.clone());
        v8.isolate.set_slot(host);

        Self {
            page_hooks: None,
            remote_objects: HashMap::new(),
            v8,
            dom,
            unhandled_rejections,
            next_object_id: 1,
        }
    }

    fn install_global_core_bridge(&mut self) {
        self.v8
            .with_context(|scope| bridge::install_core_bridge(scope));
    }

    /// Enter this runtime's V8 context inside a `TryCatch` scope, execute `f`,
    /// and flush microtasks on success.
    pub(crate) fn with_scope<T>(
        &mut self,
        f: impl FnOnce(
            &mut v8::PinnedRef<'_, v8::TryCatch<'_, '_, v8::HandleScope<'_>>>,
        ) -> Result<T, EvalError>,
    ) -> Result<T, EvalError> {
        self.v8.with_scope(f)
    }

    /// Access the private operations of this initialized DOM shim page.
    pub fn hooks(&mut self) -> PageHooks<'_> {
        PageHooks::new(&mut self.v8, self.page_hooks.as_ref())
    }

    /// Borrow the underlying `kitesurf_core::DomHandle`.
    pub fn dom(&self) -> &DomHandle {
        &self.dom
    }

    /// Drain and return all unhandled Promise rejection messages recorded so far.
    pub fn take_unhandled_rejections(&self) -> Vec<String> {
        self.unhandled_rejections.drain()
    }

    /// Evaluate a classic JavaScript script and return its typed [`JsValue`].
    pub fn eval(&mut self, source: &str) -> Result<JsValue, EvalError> {
        let (val, _) = self.eval_with_object_id(source, false)?;
        Ok(val)
    }

    /// Evaluate a classic JavaScript script, optionally retaining non-primitive
    /// results in the isolate's remote-object table for later [`Self::call_function_on`].
    pub fn eval_with_object_id(
        &mut self,
        source: &str,
        retain_object: bool,
    ) -> Result<(JsValue, Option<u64>), EvalError> {
        let (value, retained) = self.with_scope(|tc| {
            let result = compile_and_run(tc, source, "V8 source string")?;
            Ok(capture_result(tc, result, retain_object))
        })?;
        let object_id = retained.map(|handle| self.store_remote_object(handle));
        Ok((value, object_id))
    }

    /// Compile `function_declaration` and invoke it natively in V8 with optional
    /// `this` handle and typed [`JsCallArg`] arguments (for CDP `Runtime.callFunctionOn`).
    pub fn call_function_on(
        &mut self,
        function_declaration: &str,
        this_object_id: Option<u64>,
        args: &[JsCallArg],
        await_promise: bool,
        retain_object: bool,
    ) -> Result<(JsValue, Option<u64>), EvalError> {
        let this_global = this_object_id
            .map(|id| self.get_remote_object(id))
            .transpose()?;
        let resolved_args = args
            .iter()
            .map(|arg| match arg {
                JsCallArg::ObjectId(id) => self.get_remote_object(*id).map(ResolvedCallArg::Global),
                JsCallArg::Json(raw) => Ok(ResolvedCallArg::Json(raw.as_str())),
                JsCallArg::Undefined => Ok(ResolvedCallArg::Undefined),
            })
            .collect::<Result<Vec<_>, _>>()?;

        let wrapped = format!("({function_declaration})");
        let (value, retained) = self.with_scope(|tc| {
            let compiled = compile_and_run(tc, &wrapped, "V8 function declaration")?;
            let func = v8::Local::<v8::Function>::try_from(compiled).map_err(|_| {
                EvalError::message("functionDeclaration did not evaluate to a function")
            })?;

            let recv: v8::Local<v8::Value> = match &this_global {
                Some(g) => v8::Local::new(tc, g),
                None => tc.get_current_context().global(tc).into(),
            };

            let v8_args = resolved_args
                .iter()
                .map(|arg| arg.to_v8(tc))
                .collect::<Result<Vec<_>, _>>()?;

            let mut result = func
                .call(tc, recv, &v8_args)
                .ok_or_else(|| extract_exception(tc))?;
            tc.perform_microtask_checkpoint();

            if await_promise {
                result = unwrap_settled_promise(tc, result)?;
            }

            Ok(capture_result(tc, result, retain_object))
        })?;
        let object_id = retained.map(|handle| self.store_remote_object(handle));
        Ok((value, object_id))
    }

    /// Release a previously retained remote-object handle.
    pub fn release_object(&mut self, object_id: u64) {
        self.remote_objects.remove(&object_id);
    }

    fn get_remote_object(&self, id: u64) -> Result<v8::Global<v8::Value>, EvalError> {
        self.remote_objects
            .get(&id)
            .cloned()
            .ok_or_else(|| EvalError::message(format!("unknown remote object `{id}`")))
    }

    fn store_remote_object(&mut self, handle: v8::Global<v8::Value>) -> u64 {
        let id = self.next_object_id;
        self.next_object_id += 1;
        self.remote_objects.insert(id, handle);
        id
    }

    /// Evaluate a classic JavaScript script and return its stringified result.
    pub fn eval_to_string(&mut self, source: &str) -> Result<String, EvalError> {
        self.with_scope(|tc| {
            let result = compile_and_run(tc, source, "V8 source string")?;
            Ok(result
                .to_string(tc)
                .map(|s| s.to_rust_string_lossy(tc))
                .unwrap_or_default())
        })
    }
}

enum ResolvedCallArg<'a> {
    Global(v8::Global<v8::Value>),
    Json(&'a str),
    Undefined,
}

impl ResolvedCallArg<'_> {
    fn to_v8<'s>(
        &self,
        tc: &mut v8::PinnedRef<'_, v8::TryCatch<'_, 's, v8::HandleScope<'_>>>,
    ) -> Result<v8::Local<'s, v8::Value>, EvalError> {
        match self {
            Self::Global(g) => Ok(v8::Local::new(tc, g)),
            Self::Json(raw) => {
                let s = v8_str(tc, raw, "V8 JSON arg")?;
                v8::json::parse(tc, s).ok_or_else(|| extract_exception(tc))
            }
            Self::Undefined => Ok(v8::undefined(tc).into()),
        }
    }
}

fn v8_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &str,
    label: &str,
) -> Result<v8::Local<'s, v8::String>, EvalError> {
    v8::String::new(scope, value)
        .ok_or_else(|| EvalError::message(format!("failed to allocate {label}")))
}

fn compile_and_run<'s>(
    tc: &mut v8::PinnedRef<'_, v8::TryCatch<'_, 's, v8::HandleScope<'_>>>,
    source: &str,
    label: &str,
) -> Result<v8::Local<'s, v8::Value>, EvalError> {
    let code = v8_str(tc, source, label)?;
    v8::Script::compile(tc, code, None)
        .and_then(|script| script.run(tc))
        .ok_or_else(|| extract_exception(tc))
}

fn capture_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    result: v8::Local<'s, v8::Value>,
    retain_object: bool,
) -> (JsValue, Option<v8::Global<v8::Value>>) {
    let js_val = JsValue::from_v8(scope, result);
    let global_handle = (retain_object && (result.is_object() || result.is_symbol()))
        .then(|| v8::Global::new(scope, result));
    (js_val, global_handle)
}

fn unwrap_settled_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, EvalError> {
    let Ok(promise) = v8::Local::<v8::Promise>::try_from(value) else {
        return Ok(value);
    };
    match promise.state() {
        v8::PromiseState::Fulfilled => Ok(promise.result(scope)),
        v8::PromiseState::Rejected => {
            let reason = promise
                .result(scope)
                .to_string(scope)
                .map(|s| s.to_rust_string_lossy(scope))
                .unwrap_or_else(|| "Promise rejected".to_string());
            Err(EvalError::message(reason))
        }
        v8::PromiseState::Pending => Ok(value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_callbacks::test_host;

    #[test]
    fn eval_basic_js() {
        let dom = DomHandle::new("<html><body>hello</body></html>", "https://example.com/");
        let mut rt = JsRuntime::new(dom, test_host());
        assert_eq!(rt.eval_to_string("1 + 2").unwrap(), "3");
    }

    #[test]
    fn isolates_are_stateless_and_isolated() {
        // Sequential sessions on the same thread: drop rt_a before creating rt_b.
        {
            let mut rt_a = JsRuntime::new(
                DomHandle::new("<p>A</p>", "https://a.example/"),
                test_host(),
            );
            rt_a.eval_to_string("globalThis.shared = 42").unwrap();
            assert_eq!(rt_a.eval_to_string("globalThis.shared").unwrap(), "42");
            assert_eq!(
                rt_a.eval_to_string("__ksCore.baseUrl()").unwrap(),
                "https://a.example/"
            );
        }
        {
            let mut rt_b = JsRuntime::new(
                DomHandle::new("<p>B</p>", "https://b.example/"),
                test_host(),
            );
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
            let mut rt = JsRuntime::new(
                DomHandle::new("<p>T1</p>", "https://t1.example/"),
                test_host(),
            );
            rt.eval_to_string("globalThis.tag = 't1'; __ksCore.baseUrl() + '|' + globalThis.tag")
                .unwrap()
        });
        let t2 = std::thread::spawn(|| {
            let mut rt = JsRuntime::new(
                DomHandle::new("<p>T2</p>", "https://t2.example/"),
                test_host(),
            );
            rt.eval_to_string("typeof globalThis.tag + '|' + __ksCore.baseUrl()")
                .unwrap()
        });
        assert_eq!(t1.join().unwrap(), "https://t1.example/|t1");
        assert_eq!(t2.join().unwrap(), "undefined|https://t2.example/");
    }
}
