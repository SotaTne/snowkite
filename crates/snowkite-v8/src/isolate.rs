//! JavaScript evaluation and isolate-local state.

use std::collections::HashMap;

use crate::error::{extract_exception, promise_reject_callback, EvalError, UnhandledRejections};
use crate::host_callbacks::HostCallbacksHandle;
use crate::v8_context::V8Context;
use crate::value::{JsCallArg, JsValue};

/// One V8 isolate with its environment-specific bindings.
pub struct JsRuntime<B = ()> {
    // Drop all global handles before their V8 isolate.
    bindings: B,
    remote_objects: HashMap<u64, v8::Global<v8::Value>>,
    v8: V8Context,
    unhandled_rejections: UnhandledRejections,
    next_object_id: u64,
}

impl JsRuntime {
    #[cfg(test)]
    pub(crate) fn new(host: HostCallbacksHandle) -> Self {
        Self::bind(
            V8Context::new(
                v8::CreateParams::default(),
                crate::snapshot_gate::SnapshotKey::Default,
            ),
            host,
            |_| Ok(()),
        )
        .unwrap()
    }
}

impl<B> JsRuntime<B> {
    pub(crate) fn bind(
        mut v8: V8Context,
        host: HostCallbacksHandle,
        initialize: impl FnOnce(&mut V8Context) -> Result<B, EvalError>,
    ) -> Result<Self, EvalError> {
        let unhandled_rejections = UnhandledRejections::default();

        v8.enable_uncaught_stack_traces(10);
        v8.set_promise_reject_callback(promise_reject_callback);
        v8.set_slot(unhandled_rejections.clone());
        v8.set_slot(host);

        Ok(Self {
            bindings: initialize(&mut v8)?,
            remote_objects: HashMap::new(),
            v8,
            unhandled_rejections,
            next_object_id: 1,
        })
    }

    pub(crate) fn bindings(&self) -> &B {
        &self.bindings
    }

    /// Borrow the handles together with the context they belong to.
    pub(crate) fn bound_context(&mut self) -> (&mut V8Context, &B) {
        (&mut self.v8, &self.bindings)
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
    fn evaluates_javascript_without_a_document() {
        let mut rt = JsRuntime::new(test_host());
        assert_eq!(rt.eval_to_string("typeof document").unwrap(), "undefined");
        assert_eq!(rt.eval_to_string("1 + 2").unwrap(), "3");
    }
}
