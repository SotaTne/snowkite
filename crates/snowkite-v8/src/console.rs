//! Rust-side queue of `console.*` API calls emitted by page scripts.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use crate::value::JsValue;

/// Single `console.<method>(...args)` invocation captured from JS.
#[derive(Debug, Clone, PartialEq)]
pub struct ConsoleMessage {
    pub kind: String,
    pub args: Vec<JsValue>,
}

#[derive(Debug, Default)]
pub(crate) struct ConsoleQueue {
    pending: VecDeque<ConsoleMessage>,
}

pub(crate) type ConsoleQueueHandle = Rc<RefCell<ConsoleQueue>>;

impl ConsoleQueue {
    pub(crate) fn push(&mut self, kind: String, args: Vec<JsValue>) {
        self.pending.push_back(ConsoleMessage { kind, args });
    }

    pub(crate) fn drain(&mut self) -> Vec<ConsoleMessage> {
        self.pending.drain(..).collect()
    }
}

impl crate::isolate::JsRuntime {
    /// Drain all `console.*` messages emitted by page scripts in FIFO order.
    pub fn drain_console_messages(&self) -> Vec<ConsoleMessage> {
        self.console().borrow_mut().drain()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_records_and_drains_in_fifo_order() {
        let mut q = ConsoleQueue::default();
        q.push(
            "debug".to_string(),
            vec![JsValue::String("tag-1".to_string())],
        );
        q.push(
            "log".to_string(),
            vec![JsValue::String("n".to_string()), JsValue::Number(42.0)],
        );

        let drained = q.drain();
        assert_eq!(drained.len(), 2);
        assert_eq!(drained[0].kind, "debug");
        assert_eq!(drained[0].args, vec![JsValue::String("tag-1".to_string())]);
        assert_eq!(drained[1].kind, "log");
        assert_eq!(
            drained[1].args,
            vec![JsValue::String("n".to_string()), JsValue::Number(42.0)]
        );
        assert!(q.drain().is_empty());
    }
}
