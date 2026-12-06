//! V8 platform initialization, RAII isolate/context ownership, and scoped execution.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Once;

use kitesurf_core::DomHandle;

use crate::bridge;
use crate::error::{extract_exception, promise_reject_callback, EvalError, UnhandledRejections};
use crate::fetch::{FetchQueue, FetchQueueHandle, FetchResponse};
use crate::host_contract::RuntimeHook;
use crate::snapshot::DOM_SHIM_SNAPSHOT;
use crate::snapshot_gate::{acquire_isolate, IsolateGuard, SnapshotKey};
use crate::timers::{TimerQueue, TimerQueueHandle};
use crate::value::{JsCallArg, JsValue};

static V8_INIT: Once = Once::new();

/// Initialize the global V8 platform once per process.
pub fn init_v8() {
    V8_INIT.call_once(|| {
        let platform = v8::new_default_platform(0, false).make_shared();
        v8::V8::initialize_platform(platform);
        v8::V8::initialize();
    });
}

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
    fn new(mut isolate: v8::OwnedIsolate, snapshot_guard: IsolateGuard<'static>) -> Self {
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
}

/// One stateless V8 isolate bound to a `kitesurf_core::DomHandle`.
pub struct JsRuntime {
    v8: V8Context,
    dom: Rc<DomHandle>,
    unhandled_rejections: UnhandledRejections,
    timers: TimerQueueHandle,
    fetches: FetchQueueHandle,
    next_object_id: u64,
}

impl JsRuntime {
    /// Create a fresh stateless V8 isolate and bind `dom` onto `globalThis.__ksCore`.
    pub fn new(dom: DomHandle) -> Self {
        let mut rt = Self::create_raw(dom, v8::CreateParams::default(), SnapshotKey::Default);
        rt.install_global_core_bridge();
        rt
    }

    /// Create a fresh stateless V8 isolate from a pure-JS Startup Snapshot
    /// (created by [`crate::create_js_snapshot`]) and bind `dom` onto
    /// `globalThis.__ksCore`.
    pub fn from_snapshot(dom: DomHandle, snapshot: impl Into<Cow<'static, [u8]>>) -> Self {
        let snapshot = snapshot.into();
        let key = SnapshotKey::from_bytes(&snapshot);
        let params = v8::CreateParams::default().snapshot_blob(v8::StartupData::from(snapshot));
        let mut rt = Self::create_raw(dom, params, key);
        rt.install_global_core_bridge();
        rt
    }

    pub(crate) fn from_dom_shim_snapshot_raw(dom: DomHandle) -> Self {
        let params = v8::CreateParams::default()
            .snapshot_blob(v8::StartupData::from(Cow::Borrowed(DOM_SHIM_SNAPSHOT)));
        Self::create_raw(dom, params, SnapshotKey::DomShim)
    }

    pub(crate) fn create_raw(dom: DomHandle, params: v8::CreateParams, key: SnapshotKey) -> Self {
        init_v8();
        let snapshot_guard = acquire_isolate(key);

        let dom = Rc::new(dom);
        let unhandled_rejections = UnhandledRejections::default();
        let timers = Rc::new(RefCell::new(TimerQueue::default()));
        let fetches = Rc::new(RefCell::new(FetchQueue::default()));

        let mut isolate = v8::Isolate::new(params);
        isolate.set_capture_stack_trace_for_uncaught_exceptions(true, 10);
        isolate.set_promise_reject_callback(promise_reject_callback);
        isolate.set_slot(Rc::clone(&dom));
        isolate.set_slot(unhandled_rejections.clone());
        isolate.set_slot(Rc::clone(&timers));
        isolate.set_slot(Rc::clone(&fetches));

        Self {
            v8: V8Context::new(isolate, snapshot_guard),
            dom,
            unhandled_rejections,
            timers,
            fetches,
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
        v8::scope!(let handle_scope, &mut self.v8.isolate);
        let context = v8::Local::new(handle_scope, &self.v8.context);
        let scope = &mut v8::ContextScope::new(handle_scope, context);
        v8::tc_scope!(let try_catch, scope);

        let out = f(try_catch)?;
        try_catch.perform_microtask_checkpoint();
        Ok(out)
    }

    /// Invoke `globalThis[fn_name](core, opts)` and retain the returned hooks object
    /// privately on this runtime (invisible to page scripts).
    pub(crate) fn bootstrap_dom_shim(
        &mut self,
        fn_name: &str,
        string_options: &[(&str, &str)],
        pair_list_options: &[(&str, &[(String, String)])],
    ) -> Result<(), EvalError> {
        let hooks = self.with_scope(|tc| {
            let global = tc.get_current_context().global(tc);
            let key = v8::String::new(tc, fn_name)
                .ok_or_else(|| EvalError::message("failed to allocate global function key"))?;
            let val = global.get(tc, key.into()).ok_or_else(|| {
                EvalError::message(format!("missing global function `{fn_name}`"))
            })?;
            let func = v8::Local::<v8::Function>::try_from(val)
                .map_err(|_| EvalError::message(format!("`{fn_name}` is not a function")))?;

            let core_obj = bridge::create_core_object(tc);
            let js_opts = new_options_object(tc, string_options, pair_list_options)?;

            let ret = func
                .call(tc, global.into(), &[core_obj.into(), js_opts.into()])
                .ok_or_else(|| extract_exception(tc))?;
            let hooks_obj = v8::Local::<v8::Object>::try_from(ret)
                .map_err(|_| EvalError::message(format!("`{fn_name}` did not return hooks")))?;

            Ok(v8::Global::new(tc, hooks_obj))
        })?;
        self.v8.hooks = Some(hooks);
        Ok(())
    }

    pub(crate) fn call_hook_string_vec(
        &mut self,
        hook: RuntimeHook,
    ) -> Result<Vec<String>, EvalError> {
        let Some(hooks) = self.v8.hooks.clone() else {
            return Ok(Vec::new());
        };
        self.with_scope(|tc| {
            let ret = invoke_hook(tc, &hooks, hook, &[])?;
            let Ok(arr) = v8::Local::<v8::Array>::try_from(ret) else {
                return Ok(Vec::new());
            };
            let out = (0..arr.length())
                .filter_map(|i| {
                    arr.get_index(tc, i)
                        .and_then(|elem| elem.to_string(tc))
                        .map(|s| s.to_rust_string_lossy(tc))
                })
                .collect();
            Ok(out)
        })
    }

    pub(crate) fn call_hook_string_tuples(
        &mut self,
        hook: RuntimeHook,
    ) -> Result<Vec<[String; 4]>, EvalError> {
        let Some(hooks) = self.v8.hooks.clone() else {
            return Ok(Vec::new());
        };
        self.with_scope(|tc| {
            let ret = invoke_hook(tc, &hooks, hook, &[])?;
            let Ok(arr) = v8::Local::<v8::Array>::try_from(ret) else {
                return Ok(Vec::new());
            };
            let out = (0..arr.length())
                .filter_map(|i| {
                    let tuple = arr
                        .get_index(tc, i)
                        .and_then(|entry| v8::Local::<v8::Array>::try_from(entry).ok())
                        .filter(|t| t.length() >= 4)?;
                    Some(std::array::from_fn(|j| {
                        tuple
                            .get_index(tc, j as u32)
                            .and_then(|val| val.to_string(tc))
                            .map(|s| s.to_rust_string_lossy(tc))
                            .unwrap_or_default()
                    }))
                })
                .collect();
            Ok(out)
        })
    }

    pub(crate) fn call_hook_with_string(
        &mut self,
        hook: RuntimeHook,
        arg: &str,
    ) -> Result<(), EvalError> {
        let Some(hooks) = self.v8.hooks.clone() else {
            return Ok(());
        };
        self.with_scope(|tc| {
            let v8_arg = v8::String::new(tc, arg)
                .ok_or_else(|| EvalError::message("failed to allocate V8 hook argument"))?;
            invoke_hook(tc, &hooks, hook, &[v8_arg.into()])?;
            Ok(())
        })
    }

    pub(crate) fn call_hook_invoke_timer(
        &mut self,
        id: u32,
        keep_callback: bool,
    ) -> Result<(), EvalError> {
        let Some(hooks) = self.v8.hooks.clone() else {
            return Ok(());
        };
        self.with_scope(|tc| {
            let v8_id = v8::Integer::new_from_unsigned(tc, id);
            let v8_keep = v8::Boolean::new(tc, keep_callback);
            invoke_hook(
                tc,
                &hooks,
                RuntimeHook::InvokeTimer,
                &[v8_id.into(), v8_keep.into()],
            )?;
            Ok(())
        })
    }

    pub(crate) fn call_hook_resolve_fetch(
        &mut self,
        id: u32,
        response: FetchResponse,
    ) -> Result<(), EvalError> {
        let Some(hooks) = self.v8.hooks.clone() else {
            return Ok(());
        };
        self.with_scope(|tc| {
            let v8_id = v8::Integer::new_from_unsigned(tc, id);
            let v8_status = v8::Integer::new_from_unsigned(tc, u32::from(response.status));
            let v8_status_text = v8::String::new(tc, &response.status_text)
                .ok_or_else(|| EvalError::message("failed to allocate V8 statusText"))?;
            let v8_url = v8::String::new(tc, &response.url)
                .ok_or_else(|| EvalError::message("failed to allocate V8 response url"))?;

            let v8_headers = v8::Array::new(tc, response.headers.len() as i32);
            for (idx, (k, v)) in response.headers.iter().enumerate() {
                let pair = v8::Array::new(tc, 2);
                let v8_k = v8::String::new(tc, k)
                    .ok_or_else(|| EvalError::message("failed to allocate V8 header key"))?;
                let v8_v = v8::String::new(tc, v)
                    .ok_or_else(|| EvalError::message("failed to allocate V8 header value"))?;
                pair.set_index(tc, 0, v8_k.into());
                pair.set_index(tc, 1, v8_v.into());
                v8_headers.set_index(tc, idx as u32, pair.into());
            }

            let body_len = response.body.len();
            let store = v8::ArrayBuffer::new_backing_store_from_vec(response.body).make_shared();
            let ab = v8::ArrayBuffer::with_backing_store(tc, &store);
            let v8_body = v8::Uint8Array::new(tc, ab, 0, body_len)
                .ok_or_else(|| EvalError::message("failed to allocate V8 response body"))?;

            invoke_hook(
                tc,
                &hooks,
                RuntimeHook::ResolveFetch,
                &[
                    v8_id.into(),
                    v8_status.into(),
                    v8_status_text.into(),
                    v8_url.into(),
                    v8_headers.into(),
                    v8_body.into(),
                ],
            )?;
            Ok(())
        })
    }

    pub(crate) fn call_hook_reject_fetch(&mut self, id: u32, error: &str) -> Result<(), EvalError> {
        let Some(hooks) = self.v8.hooks.clone() else {
            return Ok(());
        };
        self.with_scope(|tc| {
            let v8_id = v8::Integer::new_from_unsigned(tc, id);
            let v8_err = v8::String::new(tc, error)
                .ok_or_else(|| EvalError::message("failed to allocate V8 fetch error"))?;
            invoke_hook(
                tc,
                &hooks,
                RuntimeHook::RejectFetch,
                &[v8_id.into(), v8_err.into()],
            )?;
            Ok(())
        })
    }

    #[cfg(test)]
    pub(crate) fn runtime_hook_entries(&mut self) -> Vec<(String, bool)> {
        let Some(hooks) = self.v8.hooks.clone() else {
            return Vec::new();
        };
        self.with_scope(|tc| {
            let hooks_obj = v8::Local::new(tc, &hooks);
            let Some(names) = hooks_obj.get_own_property_names(tc, Default::default()) else {
                return Ok(Vec::new());
            };
            let out = (0..names.length())
                .filter_map(|i| {
                    let key = names.get_index(tc, i)?;
                    let name = key.to_string(tc)?.to_rust_string_lossy(tc);
                    let is_fn = hooks_obj
                        .get(tc, key)
                        .and_then(|val| v8::Local::<v8::Function>::try_from(val).ok())
                        .is_some();
                    Some((name, is_fn))
                })
                .collect();
            Ok(out)
        })
        .unwrap_or_default()
    }

    pub(crate) fn timers(&self) -> &TimerQueueHandle {
        &self.timers
    }

    pub(crate) fn fetches(&self) -> &FetchQueueHandle {
        &self.fetches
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
            let code = v8::String::new(tc, source)
                .ok_or_else(|| EvalError::message("failed to allocate V8 source string"))?;
            let result = v8::Script::compile(tc, code, None)
                .and_then(|script| script.run(tc))
                .ok_or_else(|| extract_exception(tc))?;
            let js_val = JsValue::from_v8(tc, result);
            let global_handle = (retain_object && (result.is_object() || result.is_symbol()))
                .then(|| v8::Global::new(tc, result));
            Ok((js_val, global_handle))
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
        let this_global =
            match this_object_id {
                Some(id) => {
                    Some(self.v8.remote_objects.get(&id).cloned().ok_or_else(|| {
                        EvalError::message(format!("unknown remote object `{id}`"))
                    })?)
                }
                None => None,
            };
        let mut arg_globals: Vec<Option<v8::Global<v8::Value>>> = Vec::with_capacity(args.len());
        for arg in args {
            match arg {
                JsCallArg::ObjectId(id) => {
                    let g = self.v8.remote_objects.get(id).cloned().ok_or_else(|| {
                        EvalError::message(format!("unknown remote object `{id}`"))
                    })?;
                    arg_globals.push(Some(g));
                }
                JsCallArg::Json(_) | JsCallArg::Undefined => arg_globals.push(None),
            }
        }

        let wrapped = format!("({function_declaration})");
        let (value, retained) = self.with_scope(|tc| {
            let code = v8::String::new(tc, &wrapped)
                .ok_or_else(|| EvalError::message("failed to allocate V8 function declaration"))?;
            let compiled = v8::Script::compile(tc, code, None)
                .and_then(|script| script.run(tc))
                .ok_or_else(|| extract_exception(tc))?;
            let func = v8::Local::<v8::Function>::try_from(compiled).map_err(|_| {
                EvalError::message("functionDeclaration did not evaluate to a function")
            })?;

            let recv: v8::Local<v8::Value> = match &this_global {
                Some(g) => v8::Local::new(tc, g),
                None => tc.get_current_context().global(tc).into(),
            };

            let mut v8_args: Vec<v8::Local<v8::Value>> = Vec::with_capacity(args.len());
            for (arg, maybe_global) in args.iter().zip(arg_globals.iter()) {
                let v = match (arg, maybe_global) {
                    (JsCallArg::ObjectId(_), Some(g)) => v8::Local::new(tc, g),
                    (JsCallArg::Json(raw), _) => {
                        let s = v8::String::new(tc, raw)
                            .ok_or_else(|| EvalError::message("failed to allocate V8 JSON arg"))?;
                        v8::json::parse(tc, s).ok_or_else(|| extract_exception(tc))?
                    }
                    _ => v8::undefined(tc).into(),
                };
                v8_args.push(v);
            }

            let mut result = func
                .call(tc, recv, &v8_args)
                .ok_or_else(|| extract_exception(tc))?;
            tc.perform_microtask_checkpoint();

            if await_promise {
                if let Ok(promise) = v8::Local::<v8::Promise>::try_from(result) {
                    match promise.state() {
                        v8::PromiseState::Fulfilled => {
                            result = promise.result(tc);
                        }
                        v8::PromiseState::Rejected => {
                            let reason = promise
                                .result(tc)
                                .to_string(tc)
                                .map(|s| s.to_rust_string_lossy(tc))
                                .unwrap_or_else(|| "Promise rejected".to_string());
                            return Err(EvalError::message(reason));
                        }
                        v8::PromiseState::Pending => {}
                    }
                }
            }

            let js_val = JsValue::from_v8(tc, result);
            let global_handle = (retain_object && (result.is_object() || result.is_symbol()))
                .then(|| v8::Global::new(tc, result));
            Ok((js_val, global_handle))
        })?;
        let object_id = retained.map(|handle| self.store_remote_object(handle));
        Ok((value, object_id))
    }

    /// Release a previously retained remote-object handle.
    pub fn release_object(&mut self, object_id: u64) {
        self.v8.remote_objects.remove(&object_id);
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
            let code = v8::String::new(tc, source)
                .ok_or_else(|| EvalError::message("failed to allocate V8 source string"))?;
            let result = v8::Script::compile(tc, code, None)
                .and_then(|script| script.run(tc))
                .ok_or_else(|| extract_exception(tc))?;
            Ok(result
                .to_string(tc)
                .map(|s| s.to_rust_string_lossy(tc))
                .unwrap_or_default())
        })
    }
}

fn invoke_hook<'s>(
    tc: &mut v8::PinnedRef<'_, v8::TryCatch<'_, 's, v8::HandleScope<'_>>>,
    hooks: &v8::Global<v8::Object>,
    hook: RuntimeHook,
    args: &[v8::Local<'s, v8::Value>],
) -> Result<v8::Local<'s, v8::Value>, EvalError> {
    let method = hook.name();
    let hooks_obj = v8::Local::new(tc, hooks);
    let key = v8::String::new(tc, method)
        .ok_or_else(|| EvalError::message("failed to allocate V8 hook key"))?;
    let val = hooks_obj
        .get(tc, key.into())
        .ok_or_else(|| EvalError::message(format!("missing runtime hook `{method}`")))?;
    let func = v8::Local::<v8::Function>::try_from(val)
        .map_err(|_| EvalError::message(format!("runtime hook `{method}` is not a function")))?;
    func.call(tc, hooks_obj.into(), args)
        .ok_or_else(|| extract_exception(tc))
}

fn new_options_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    string_entries: &[(&str, &str)],
    pair_lists: &[(&str, &[(String, String)])],
) -> Result<v8::Local<'s, v8::Object>, EvalError> {
    let obj = v8::Object::new(scope);
    for &(key, value) in string_entries {
        let k = v8::String::new(scope, key)
            .ok_or_else(|| EvalError::message("failed to allocate V8 option key"))?;
        let v = v8::String::new(scope, value)
            .ok_or_else(|| EvalError::message("failed to allocate V8 option value"))?;
        obj.set(scope, k.into(), v.into());
    }
    for &(key, pairs) in pair_lists {
        let k = v8::String::new(scope, key)
            .ok_or_else(|| EvalError::message("failed to allocate V8 option key"))?;
        let arr = v8::Array::new(scope, pairs.len() as i32);
        for (idx, (pk, pv)) in pairs.iter().enumerate() {
            let pair = v8::Array::new(scope, 2);
            let v8_pk = v8::String::new(scope, pk)
                .ok_or_else(|| EvalError::message("failed to allocate V8 storage key"))?;
            let v8_pv = v8::String::new(scope, pv)
                .ok_or_else(|| EvalError::message("failed to allocate V8 storage value"))?;
            pair.set_index(scope, 0, v8_pk.into());
            pair.set_index(scope, 1, v8_pv.into());
            arr.set_index(scope, idx as u32, pair.into());
        }
        obj.set(scope, k.into(), arr.into());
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
