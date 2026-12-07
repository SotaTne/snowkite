//! Host callback trait for JS -> Rust runtime requests (timers, fetch, console).
//!
//! `snowkite-v8` defines only this pure trait and a [`NoopHost`] default;
//! concrete task queues (`TimerQueue`, `FetchQueue`, `ConsoleQueue`) live in
//! `snowkite-runtime`.

use std::cell::RefCell;
use std::rc::Rc;

use crate::value::JsValue;

/// Receiver for JS -> Rust host requests forwarded by `HostCore` in `bridge.rs`.
pub trait HostCallbacks {
    fn schedule_timer(&mut self, _delay_ms: f64, _repeat: bool) -> u32 {
        0
    }

    fn clear_timer(&mut self, _id: u32) {}

    fn enqueue_fetch(
        &mut self,
        _url: String,
        _method: String,
        _headers: Vec<(String, String)>,
        _body: Option<Vec<u8>>,
    ) -> u32 {
        0
    }

    fn console_call(&mut self, _kind: String, _args: Vec<JsValue>) {}
}

/// Shared handle stored in the V8 isolate slot for host callbacks.
pub type HostCallbacksHandle = Rc<RefCell<dyn HostCallbacks>>;

/// Default no-op host used when a [`crate::JsRuntime`] is constructed without
/// an external runtime host (e.g. standalone unit tests).
#[derive(Debug, Default)]
pub struct NoopHost;

impl HostCallbacks for NoopHost {}

pub(crate) fn noop_host_handle() -> HostCallbacksHandle {
    Rc::new(RefCell::new(NoopHost))
}
