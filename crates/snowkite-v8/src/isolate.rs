//! V8 platform initialization, RAII isolate/context ownership, and scoped execution.

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Once;

use kitesurf_core::DomHandle;

use crate::bridge;
use crate::error::{extract_exception, promise_reject_callback, EvalError, UnhandledRejections};
use crate::snapshot::DOM_SHIM_SNAPSHOT;
use crate::snapshot_gate::{acquire_isolate, IsolateGuard, SnapshotKey};
use crate::timers::{TimerQueue, TimerQueueHandle};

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

        let mut isolate = v8::Isolate::new(params);
        isolate.set_capture_stack_trace_for_uncaught_exceptions(true, 10);
        isolate.set_promise_reject_callback(promise_reject_callback);
        isolate.set_slot(Rc::clone(&dom));
        isolate.set_slot(unhandled_rejections.clone());
        isolate.set_slot(Rc::clone(&timers));

        Self {
            v8: V8Context::new(isolate, snapshot_guard),
            dom,
            unhandled_rejections,
            timers,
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

    /// Invoke `globalThis[fn_name](core, opts)`, validate every [`crate::host_contract::RuntimeHook`]
    /// is present as a function, and retain the returned hooks object privately on this runtime.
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

            for &hook in crate::host_contract::RuntimeHook::ALL {
                let name = hook.name();
                let hk = v8::String::new(tc, name)
                    .ok_or_else(|| EvalError::message("failed to allocate hook key"))?;
                let hv = hooks_obj
                    .get(tc, hk.into())
                    .ok_or_else(|| EvalError::message(format!("missing runtime hook `{name}`")))?;
                v8::Local::<v8::Function>::try_from(hv).map_err(|_| {
                    EvalError::message(format!("runtime hook `{name}` is not a function"))
                })?;
            }

            Ok(v8::Global::new(tc, hooks_obj))
        })?;
        self.v8.hooks = Some(hooks);
        Ok(())
    }

    pub(crate) fn call_hook_string_vec(
        &mut self,
        hook: crate::host_contract::RuntimeHook,
    ) -> Result<Vec<String>, EvalError> {
        let Some(hooks) = self.v8.hooks.clone() else {
            return Ok(Vec::new());
        };
        self.with_scope(|tc| {
            let ret = invoke_hook(tc, &hooks, hook.name(), &[])?;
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
        hook: crate::host_contract::RuntimeHook,
    ) -> Result<Vec<[String; 4]>, EvalError> {
        let Some(hooks) = self.v8.hooks.clone() else {
            return Ok(Vec::new());
        };
        self.with_scope(|tc| {
            let ret = invoke_hook(tc, &hooks, hook.name(), &[])?;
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
        hook: crate::host_contract::RuntimeHook,
        arg: &str,
    ) -> Result<(), EvalError> {
        let Some(hooks) = self.v8.hooks.clone() else {
            return Ok(());
        };
        self.with_scope(|tc| {
            let v8_arg = v8::String::new(tc, arg)
                .ok_or_else(|| EvalError::message("failed to allocate V8 hook argument"))?;
            invoke_hook(tc, &hooks, hook.name(), &[v8_arg.into()])?;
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
                crate::host_contract::RuntimeHook::InvokeTimer.name(),
                &[v8_id.into(), v8_keep.into()],
            )?;
            Ok(())
        })
    }

    #[cfg(test)]
    pub(crate) fn runtime_hook_names(&mut self) -> Vec<String> {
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
                    names
                        .get_index(tc, i)
                        .and_then(|v| v.to_string(tc))
                        .map(|s| s.to_rust_string_lossy(tc))
                })
                .collect();
            Ok(out)
        })
        .unwrap_or_default()
    }

    pub(crate) fn timers(&self) -> &TimerQueueHandle {
        &self.timers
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
    method: &str,
    args: &[v8::Local<'s, v8::Value>],
) -> Result<v8::Local<'s, v8::Value>, EvalError> {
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
