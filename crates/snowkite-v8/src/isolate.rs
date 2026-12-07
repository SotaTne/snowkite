//! RAII V8 isolate/context ownership, scoped execution, and `dom-shim` bootstrap.

use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;

use kitesurf_core::DomHandle;

use crate::bridge;
use crate::error::{extract_exception, promise_reject_callback, EvalError, UnhandledRejections};
use crate::host_callbacks::{noop_host_handle, HostCallbacksHandle};
use crate::host_contract::conv::{FromHookReturn, ToHookArgs};
use crate::host_contract::{DomShimOptions, RuntimeHook, BOOTSTRAP_HOOK};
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
    next_object_id: u64,
}

impl JsRuntime {
    /// Create a fresh stateless V8 isolate and bind `dom` onto `globalThis.__ksCore`.
    pub fn new(dom: DomHandle) -> Self {
        let mut rt = Self::create_raw(
            dom,
            v8::CreateParams::default(),
            SnapshotKey::Default,
            noop_host_handle(),
        );
        rt.install_global_core_bridge();
        rt
    }

    /// Create a fresh stateless V8 isolate from a pure-JS Startup Snapshot
    /// (created by [`crate::create_js_snapshot`]) and bind `dom` onto
    /// `globalThis.__ksCore`.
    pub fn from_snapshot(dom: DomHandle, snapshot: impl Into<Cow<'static, [u8]>>) -> Self {
        let snapshot = snapshot.into();
        let key = SnapshotKey::from_bytes(&snapshot, DOM_SHIM_SNAPSHOT);
        let params = v8::CreateParams::default().snapshot_blob(v8::StartupData::from(snapshot));
        let mut rt = Self::create_raw(dom, params, key, noop_host_handle());
        rt.install_global_core_bridge();
        rt
    }

    /// Create a fresh stateless V8 isolate from the build-time `dom-shim`
    /// Startup Snapshot and wire `document` / `window` using `dom.base_url()`.
    pub fn with_dom_shim(dom: DomHandle) -> Result<Self, EvalError> {
        let opts = DomShimOptions::for_url(dom.base_url());
        Self::with_dom_shim_options(dom, &opts)
    }

    /// Create a fresh stateless V8 isolate from the build-time `dom-shim`
    /// Startup Snapshot with explicit [`DomShimOptions`] and a no-op host.
    pub fn with_dom_shim_options(dom: DomHandle, opts: &DomShimOptions) -> Result<Self, EvalError> {
        Self::with_dom_shim_and_host(dom, opts, noop_host_handle())
    }

    /// Create a fresh stateless V8 isolate from the build-time `dom-shim`
    /// Startup Snapshot with explicit [`DomShimOptions`] and a caller-supplied
    /// [`HostCallbacksHandle`] (owned by `snowkite-runtime`).
    pub fn with_dom_shim_and_host(
        dom: DomHandle,
        opts: &DomShimOptions,
        host: HostCallbacksHandle,
    ) -> Result<Self, EvalError> {
        let params = v8::CreateParams::default()
            .snapshot_blob(v8::StartupData::from(Cow::Borrowed(DOM_SHIM_SNAPSHOT)));
        let mut rt = Self::create_raw(dom, params, SnapshotKey::DomShim, host);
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

    fn create_raw(
        dom: DomHandle,
        params: v8::CreateParams,
        key: SnapshotKey,
        host: HostCallbacksHandle,
    ) -> Self {
        init_v8();
        let snapshot_guard = acquire_isolate(key);

        let dom = Rc::new(dom);
        let unhandled_rejections = UnhandledRejections::default();

        let mut isolate = v8::Isolate::new(params);
        isolate.set_capture_stack_trace_for_uncaught_exceptions(true, 10);
        isolate.set_promise_reject_callback(promise_reject_callback);
        isolate.set_slot(Rc::clone(&dom));
        isolate.set_slot(unhandled_rejections.clone());
        isolate.set_slot(host);

        Self {
            v8: V8Context::new(isolate, snapshot_guard),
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
        v8::scope!(let handle_scope, &mut self.v8.isolate);
        let context = v8::Local::new(handle_scope, &self.v8.context);
        let scope = &mut v8::ContextScope::new(handle_scope, context);
        v8::tc_scope!(let try_catch, scope);

        let out = f(try_catch)?;
        try_catch.perform_microtask_checkpoint();
        Ok(out)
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
            let key = v8_str(tc, fn_name, "global function key")?;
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

fn new_options_object<'s>(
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
    fn dom_shim_headers_case_insensitive_operations() {
        let dom = DomHandle::new("<html><body></body></html>", "https://headers.test/");
        let mut rt = JsRuntime::with_dom_shim(dom).unwrap();

        let out = rt
            .eval_to_string(
                r#"
                const h = new Headers({ "X-Alpha": "1", "x-beta": "2" });
                h.append("x-alpha", "3");
                h.set("X-Beta", "20");
                const hadBeta = h.has("X-BETA");
                h.delete("x-beta");
                const entries = Array.from(h.entries()).map(([k, v]) => k + "=" + v).join(";");
                [h.get("x-alpha"), hadBeta, h.has("x-beta"), entries].join("|");
                "#,
            )
            .unwrap();

        assert_eq!(out, "1, 3|true|false|x-alpha=1, 3");
    }

    #[test]
    fn dom_shim_window_globals_expose_self_location_navigator_and_base64() {
        let dom = DomHandle::new(
            "<html><body></body></html>",
            "https://app.example:8443/path/page.html?q=1#sec",
        );
        let mut rt = JsRuntime::with_dom_shim(dom).unwrap();

        let out = rt
            .eval_to_string(
                r#"
                let btoaErr = "";
                try { btoa("あ"); } catch (e) { btoaErr = e.name; }
                let atobErr = "";
                try { atob("!!!"); } catch (e) { atobErr = e.name; }
                console.log("smoke");
                [
                    self === globalThis,
                    top === globalThis,
                    parent === globalThis,
                    location.origin,
                    location.pathname,
                    location.search,
                    location.hash,
                    document.location === location,
                    navigator.webdriver,
                    navigator.userAgent.includes("Mozilla"),
                    btoa("Snowkite!"),
                    atob("U25vd2tpdGUh"),
                    btoaErr,
                    atobErr,
                ].join("|");
                "#,
            )
            .unwrap();

        assert_eq!(
            out,
            "true|true|true|https://app.example:8443|/path/page.html|?q=1|#sec|true|true|true|U25vd2tpdGUh|Snowkite!|InvalidCharacterError|InvalidCharacterError"
        );
    }
}
