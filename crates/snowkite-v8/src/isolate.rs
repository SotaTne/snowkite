//! RAII V8 isolate/context ownership, scoped execution, and `dom-shim` bootstrap.

use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;

use kitesurf_core::DomHandle;

use crate::bridge;
use crate::dom_shim::{InitialPageState, BOOTSTRAP_HOOK, DECODE_HTML_HOOK};
use crate::error::{extract_exception, promise_reject_callback, EvalError, UnhandledRejections};
use crate::host_callbacks::HostCallbacksHandle;
use crate::host_contract::conv::{FromHookReturn, ToHookArg, ToHookArgs};
use crate::host_contract::RuntimeHook;
use crate::snapshot::{init_v8, DOM_SHIM_SNAPSHOT};
use crate::snapshot_gate::{acquire_isolate, IsolateGuard, SnapshotKey};
use crate::value::{JsCallArg, JsValue};

/// Owns a `v8::OwnedIsolate`, its `v8::Global<v8::Context>`, and optional private
/// runtime hooks with guaranteed drop ordering: global handles MUST be declared
/// before `isolate`, and `_snapshot_guard` MUST be declared last so the gate is
/// only released after `isolate` has been completely disposed.
struct V8Context {
    remote_objects: HashMap<u64, v8::Global<v8::Value>>,
    hooks: Option<v8::Global<v8::Object>>,
    context: v8::Global<v8::Context>,
    isolate: v8::OwnedIsolate,
    _snapshot_guard: IsolateGuard<'static>,
}

impl V8Context {
    fn new(params: v8::CreateParams, key: SnapshotKey) -> Self {
        init_v8();
        let snapshot_guard = acquire_isolate(key);
        let mut isolate = v8::Isolate::new(params);
        let context = {
            v8::scope!(let handle_scope, &mut isolate);
            let context = v8::Context::new(handle_scope, Default::default());
            v8::Global::new(handle_scope, context)
        };
        Self {
            remote_objects: HashMap::new(),
            hooks: None,
            context,
            isolate,
            _snapshot_guard: snapshot_guard,
        }
    }
    fn from_dom_shim_snapshot() -> Self {
        let params = v8::CreateParams::default()
            .snapshot_blob(v8::StartupData::from(Cow::Borrowed(DOM_SHIM_SNAPSHOT)));
        Self::new(params, SnapshotKey::DomShim)
    }

    /// Enter the V8 context inside a `TryCatch` scope, execute `f`,
    /// and flush microtasks on success.
    fn with_scope<T>(
        &mut self,
        f: impl FnOnce(
            &mut v8::PinnedRef<'_, v8::TryCatch<'_, '_, v8::HandleScope<'_>>>,
        ) -> Result<T, EvalError>,
    ) -> Result<T, EvalError> {
        v8::scope!(let handle_scope, &mut self.isolate);
        let context = v8::Local::new(handle_scope, &self.context);
        let scope = &mut v8::ContextScope::new(handle_scope, context);
        v8::tc_scope!(let try_catch, scope);

        let out = f(try_catch)?;
        try_catch.perform_microtask_checkpoint();
        Ok(out)
    }
}

/// One stateless V8 isolate bound to a `kitesurf_core::DomHandle`.
pub struct JsRuntime {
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
        let mut rt = Self::bind(V8Context::from_dom_shim_snapshot(), dom, host);
        rt.bootstrap_page(initial_page_state, "UTF-8", None)?;
        Ok(rt)
    }

    /// Decode an HTTP document and boot its DOM in the same V8 isolate.
    pub fn with_html_bytes(
        bytes: Vec<u8>,
        content_type: &str,
        initial_page_state: &InitialPageState,
        host: HostCallbacksHandle,
    ) -> Result<(Self, String), EvalError> {
        let mut v8 = V8Context::from_dom_shim_snapshot();
        // Build the same private core object for HTML decoding and DOM bootstrap.
        // The decoding hook uses only the callbacks that work before the DOM is bound.
        let core = v8.with_scope(|tc| {
            let core = bridge::create_core_object(tc);
            Ok(v8::Global::new(tc, core))
        })?;
        let (html, character_set) = decode_html(&mut v8, &core, bytes, content_type)?;
        let dom = DomHandle::new(&html, &initial_page_state.page_url);
        let mut rt = Self::bind(v8, dom, host);
        rt.bootstrap_page(initial_page_state, character_set, Some(core))?;
        Ok((rt, html))
    }

    fn bootstrap_page(
        &mut self,
        state: &InitialPageState,
        character_set: &str,
        core: Option<v8::Global<v8::Object>>,
    ) -> Result<(), EvalError> {
        self.bootstrap_dom_shim(
            BOOTSTRAP_HOOK,
            core,
            &state.string_entries(character_set),
            &state.pair_entries(),
        )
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
            v8,
            dom,
            unhandled_rejections,
            next_object_id: 1,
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
        self.v8.with_scope(f)
    }

    fn with_hooks<T>(
        &mut self,
        default: T,
        f: impl FnOnce(
            &mut v8::PinnedRef<'_, v8::TryCatch<'_, '_, v8::HandleScope<'_>>>,
            &v8::Global<v8::Object>,
        ) -> Result<T, EvalError>,
    ) -> Result<T, EvalError> {
        let Some(hooks) = self.v8.hooks.clone() else {
            return Ok(default);
        };
        self.with_scope(|tc| f(tc, &hooks))
    }

    /// Invoke `globalThis[fn_name](core, initialPageState)` and retain the returned hooks object
    /// privately on this runtime (invisible to page scripts).
    pub(crate) fn bootstrap_dom_shim(
        &mut self,
        fn_name: &str,
        core: Option<v8::Global<v8::Object>>,
        string_entries: &[(&str, &str)],
        pair_list_entries: &[(&str, &[(String, String)])],
    ) -> Result<(), EvalError> {
        let hooks = self.with_scope(|tc| {
            let global = tc.get_current_context().global(tc);
            let key = v8_str(tc, fn_name, "global function key")?;
            let val = global.get(tc, key.into()).ok_or_else(|| {
                EvalError::message(format!("missing global function `{fn_name}`"))
            })?;
            let func = v8::Local::<v8::Function>::try_from(val)
                .map_err(|_| EvalError::message(format!("`{fn_name}` is not a function")))?;

            let core_obj = match core {
                Some(core) => v8::Local::new(tc, &core),
                None => bridge::create_core_object(tc),
            };
            let initial_page_state = new_initial_page_state(tc, string_entries, pair_list_entries)?;

            let ret = func
                .call(
                    tc,
                    global.into(),
                    &[core_obj.into(), initial_page_state.into()],
                )
                .ok_or_else(|| extract_exception(tc))?;
            let hooks_obj = v8::Local::<v8::Object>::try_from(ret)
                .map_err(|_| EvalError::message(format!("`{fn_name}` did not return hooks")))?;

            Ok(v8::Global::new(tc, hooks_obj))
        })?;
        self.v8.hooks = Some(hooks);
        Ok(())
    }

    pub(crate) fn call_hook<A: ToHookArgs, R: FromHookReturn>(
        &mut self,
        hook: RuntimeHook,
        args: A,
    ) -> Result<R, EvalError> {
        self.with_hooks(R::default_when_unhooked(), |tc, hooks| {
            let ret = args.with_hook_args(tc, |scope, v8_args| {
                let method = hook.name();
                let hooks_obj = v8::Local::new(scope, hooks);
                let key = v8_str(scope, method, "V8 hook key")?;
                let val = hooks_obj.get(scope, key.into()).ok_or_else(|| {
                    EvalError::message(format!("missing runtime hook `{method}`"))
                })?;
                let func = v8::Local::<v8::Function>::try_from(val).map_err(|_| {
                    EvalError::message(format!("runtime hook `{method}` is not a function"))
                })?;
                Ok(func.call(scope, hooks_obj.into(), v8_args))
            })?;
            let ret = ret.ok_or_else(|| extract_exception(tc))?;
            R::from_hook_return(tc, ret)
        })
    }

    #[cfg(test)]
    pub(crate) fn runtime_hook_entries(&mut self) -> Vec<(String, bool)> {
        self.with_hooks(Vec::new(), |tc, hooks| {
            let hooks_obj = v8::Local::new(tc, hooks);
            let Some(names) = hooks_obj.get_own_property_names(tc, Default::default()) else {
                return Ok(Vec::new());
            };
            Ok((0..names.length())
                .filter_map(|i| {
                    let key = names.get_index(tc, i)?;
                    let name = key.to_string(tc)?.to_rust_string_lossy(tc);
                    let is_fn = hooks_obj
                        .get(tc, key)
                        .and_then(|val| v8::Local::<v8::Function>::try_from(val).ok())
                        .is_some();
                    Some((name, is_fn))
                })
                .collect())
        })
        .unwrap_or_default()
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
        self.v8.remote_objects.remove(&object_id);
    }

    fn get_remote_object(&self, id: u64) -> Result<v8::Global<v8::Value>, EvalError> {
        self.v8
            .remote_objects
            .get(&id)
            .cloned()
            .ok_or_else(|| EvalError::message(format!("unknown remote object `{id}`")))
    }

    fn store_remote_object(&mut self, handle: v8::Global<v8::Value>) -> u64 {
        let id = self.next_object_id;
        self.next_object_id += 1;
        self.v8.remote_objects.insert(id, handle);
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

fn decode_html(
    context: &mut V8Context,
    core: &v8::Global<v8::Object>,
    bytes: Vec<u8>,
    content_type: &str,
) -> Result<(String, &'static str), EvalError> {
    // The HTML parser and script scanner each discard the leading BOM.
    // Preserve it here so a second BOM survives as document text.
    if let Some((encoding, _)) = encoding_rs::Encoding::for_bom(&bytes) {
        let (html, _) = encoding.decode_without_bom_handling(&bytes);
        return Ok((html.into_owned(), encoding.name()));
    }

    context.with_scope(|tc| {
        let global = tc.get_current_context().global(tc);
        let key = v8_str(tc, DECODE_HTML_HOOK, "HTML decoder hook")?;
        let hook = global
            .get(tc, key.into())
            .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
            .ok_or_else(|| EvalError::message("missing HTML decoder hook"))?;
        let core = v8::Local::new(tc, core);
        let bytes = bytes.to_hook_arg(tc)?;
        let content_type = v8_str(tc, content_type, "Content-Type")?;
        let result = hook
            .call(
                tc,
                global.into(),
                &[core.into(), bytes, content_type.into()],
            )
            .ok_or_else(|| extract_exception(tc))?;
        let result = v8::Local::<v8::Object>::try_from(result)
            .map_err(|_| EvalError::message("invalid HTML decoder result"))?;
        let mut read_string = |name| {
            let key = v8_str(tc, name, "HTML decoder result key")?;
            result
                .get(tc, key.into())
                .and_then(|value| v8::Local::<v8::String>::try_from(value).ok())
                .map(|value| value.to_rust_string_lossy(tc))
                .ok_or_else(|| EvalError::message(format!("invalid HTML decoder result: {name}")))
        };
        let html = read_string("html")?;
        let label = read_string("charset")?;
        let encoding = encoding_rs::Encoding::for_label(label.as_bytes())
            .ok_or_else(|| EvalError::message(format!("unknown HTML encoding: {label}")))?;
        Ok((html, encoding.name()))
    })
}

fn v8_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &str,
    label: &str,
) -> Result<v8::Local<'s, v8::String>, EvalError> {
    v8::String::new(scope, value)
        .ok_or_else(|| EvalError::message(format!("failed to allocate {label}")))
}

fn v8_string_pairs<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pairs: &[(String, String)],
    label: &str,
) -> Result<v8::Local<'s, v8::Array>, EvalError> {
    let arr = v8::Array::new(scope, pairs.len() as i32);
    for (idx, (k, v)) in pairs.iter().enumerate() {
        let pair = v8::Array::new(scope, 2);
        let v8_k = v8_str(scope, k, &format!("{label} key"))?;
        let v8_v = v8_str(scope, v, &format!("{label} value"))?;
        pair.set_index(scope, 0, v8_k.into());
        pair.set_index(scope, 1, v8_v.into());
        arr.set_index(scope, idx as u32, pair.into());
    }
    Ok(arr)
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

fn new_initial_page_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    string_entries: &[(&str, &str)],
    pair_lists: &[(&str, &[(String, String)])],
) -> Result<v8::Local<'s, v8::Object>, EvalError> {
    let obj = v8::Object::new(scope);
    for &(key, value) in string_entries {
        let k = v8_str(scope, key, "V8 option key")?;
        let v = v8_str(scope, value, "V8 option value")?;
        obj.set(scope, k.into(), v.into());
    }
    for &(key, pairs) in pair_lists {
        let k = v8_str(scope, key, "V8 option key")?;
        let arr = v8_string_pairs(scope, pairs, "V8 storage")?;
        obj.set(scope, k.into(), arr.into());
    }
    Ok(obj)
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
