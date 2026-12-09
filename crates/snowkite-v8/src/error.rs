//! V8 evaluation errors and unhandled Promise rejection tracking.

use std::cell::RefCell;
use std::rc::Rc;

pub(crate) fn throw_type_error(scope: &mut v8::PinScope<'_, '_>, message: &str) {
    let message = v8::String::new(scope, message).unwrap();
    let exception = v8::Exception::type_error(scope, message);
    scope.throw_exception(exception);
}

pub(crate) fn throw_range_error(scope: &mut v8::PinScope<'_, '_>, message: &str) {
    let message = v8::String::new(scope, message).unwrap();
    let exception = v8::Exception::range_error(scope, message);
    scope.throw_exception(exception);
}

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

#[cfg(test)]
mod tests {
    use crate::host_callbacks::test_host;
    use crate::{DomHandle, JsRuntime};

    #[test]
    fn eval_syntax_error_returns_err() {
        let dom = DomHandle::new("<html><body></body></html>", "https://example.com/");
        let mut rt = JsRuntime::new(dom, test_host());
        let err = rt.eval_to_string("function (").unwrap_err();
        assert!(
            err.message.contains("SyntaxError"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn eval_runtime_exception_recovers_cleanly() {
        let dom = DomHandle::new("<html><body></body></html>", "https://example.com/");
        let mut rt = JsRuntime::new(dom, test_host());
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
    fn eval_runtime_exception_captures_stack_trace() {
        let dom = DomHandle::new("<html><body></body></html>", "https://example.com/");
        let mut rt = JsRuntime::new(dom, test_host());
        let err = rt
            .eval_to_string(
                r#"
                function innerBoom() { throw new Error("nested boom"); }
                function outerCaller() { innerBoom(); }
                outerCaller();
                "#,
            )
            .unwrap_err();
        assert!(
            err.message.contains("Error: nested boom"),
            "unexpected message: {}",
            err.message
        );
        let stack = err.stack.expect("expected stack trace to be captured");
        assert!(
            stack.contains("innerBoom") && stack.contains("outerCaller"),
            "expected function names in stack trace, got:\n{stack}"
        );
    }

    #[test]
    fn unhandled_promise_rejection_is_recorded() {
        let dom = DomHandle::new("<html><body></body></html>", "https://example.com/");
        let mut rt = JsRuntime::new(dom, test_host());

        rt.eval_to_string("Promise.reject(new Error('async boom')); 'ok'")
            .unwrap();

        let rejections = rt.take_unhandled_rejections();
        assert_eq!(rejections.len(), 1);
        assert!(
            rejections[0].contains("Error: async boom"),
            "unexpected rejection: {:?}",
            rejections
        );
        assert!(rt.take_unhandled_rejections().is_empty());
    }

    #[test]
    fn handled_promise_rejection_is_not_recorded() {
        let dom = DomHandle::new("<html><body></body></html>", "https://example.com/");
        let mut rt = JsRuntime::new(dom, test_host());

        rt.eval_to_string("Promise.reject(new Error('caught')).catch(() => {}); 'ok'")
            .unwrap();

        assert!(rt.take_unhandled_rejections().is_empty());
    }
}
