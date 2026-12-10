//! Ownership and scoped execution of a V8 context.

use std::borrow::Cow;

use crate::error::EvalError;
use crate::snapshot::{init_v8, DOM_SHIM_SNAPSHOT};
use crate::snapshot_gate::{acquire_isolate, IsolateGuard, SnapshotKey};

/// Drop the global context before its isolate, then release the snapshot gate.
pub(crate) struct V8Context {
    context: v8::Global<v8::Context>,
    isolate: v8::OwnedIsolate,
    _snapshot_guard: IsolateGuard<'static>,
}

impl V8Context {
    pub(crate) fn new(params: v8::CreateParams, key: SnapshotKey) -> Self {
        init_v8();
        let snapshot_guard = acquire_isolate(key);
        let mut isolate = v8::Isolate::new(params);
        let context = {
            v8::scope!(let handle_scope, &mut isolate);
            let context = v8::Context::new(handle_scope, Default::default());
            v8::Global::new(handle_scope, context)
        };
        Self {
            context,
            isolate,
            _snapshot_guard: snapshot_guard,
        }
    }

    pub(crate) fn from_dom_shim_snapshot() -> Self {
        let params = v8::CreateParams::default()
            .snapshot_blob(v8::StartupData::from(Cow::Borrowed(DOM_SHIM_SNAPSHOT)));
        Self::new(params, SnapshotKey::DomShim)
    }

    pub(crate) fn enable_uncaught_stack_traces(&mut self, frame_limit: i32) {
        self.isolate
            .set_capture_stack_trace_for_uncaught_exceptions(true, frame_limit);
    }

    pub(crate) fn set_promise_reject_callback(&mut self, callback: v8::PromiseRejectCallback) {
        self.isolate.set_promise_reject_callback(callback);
    }

    pub(crate) fn set_slot<T: 'static>(&mut self, value: T) {
        self.isolate.set_slot(value);
    }

    pub(crate) fn with_context<T>(
        &mut self,
        f: impl FnOnce(&mut v8::ContextScope<'_, '_, v8::HandleScope<'_>>) -> T,
    ) -> T {
        v8::scope!(let handle_scope, &mut self.isolate);
        let context = v8::Local::new(handle_scope, &self.context);
        let scope = &mut v8::ContextScope::new(handle_scope, context);
        f(scope)
    }

    /// Enter the V8 context inside a `TryCatch` scope, execute `f`,
    /// and flush microtasks on success.
    pub(crate) fn with_scope<T>(
        &mut self,
        f: impl FnOnce(
            &mut v8::PinnedRef<'_, v8::TryCatch<'_, '_, v8::HandleScope<'_>>>,
        ) -> Result<T, EvalError>,
    ) -> Result<T, EvalError> {
        self.with_context(|scope| {
            v8::tc_scope!(let try_catch, scope);
            let out = f(try_catch)?;
            try_catch.perform_microtask_checkpoint();
            Ok(out)
        })
    }
}
