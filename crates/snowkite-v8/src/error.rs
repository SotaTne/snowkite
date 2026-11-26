//! V8 evaluation errors and unhandled Promise rejection tracking.

use std::cell::RefCell;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalError {
    pub message: String,
    pub stack: Option<String>,
}

impl EvalError {
    pub(crate) fn message(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
            stack: None,
        }
    }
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
pub(crate) struct UnhandledRejections(Rc<RefCell<Vec<(i32, String)>>>);

impl UnhandledRejections {
    pub(crate) fn drain(&self) -> Vec<String> {
        self.0.borrow_mut().drain(..).map(|(_, msg)| msg).collect()
    }
}

pub(crate) extern "C" fn promise_reject_callback(message: v8::PromiseRejectMessage<'_>) {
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
