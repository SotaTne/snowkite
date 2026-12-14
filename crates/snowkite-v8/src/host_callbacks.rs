//! Host callback trait for JS -> Rust runtime requests (timers, fetch, console).
//!
//! `snowkite-v8` defines only this pure trait; concrete task queues
//! (`TimerQueue`, `FetchQueue`, `ConsoleQueue`) live in `snowkite-runtime`.

use std::cell::RefCell;
use std::rc::Rc;

use crate::value::JsValue;

/// Which response policy applies to a queued HTTP request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchDestination {
    Fetch,
    Iframe,
}

/// Receiver for JS -> Rust host requests forwarded by `HostCore` in `bridge.rs`.
pub trait HostCallbacks {
    fn schedule_timer(&mut self, delay_ms: f64, repeat: bool) -> u32;

    fn clear_timer(&mut self, id: u32);

    fn enqueue_fetch(
        &mut self,
        destination: FetchDestination,
        url: String,
        method: String,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
    ) -> u32;

    fn console_call(&mut self, kind: String, args: Vec<JsValue>);
}

/// Shared handle stored in the V8 isolate slot for host callbacks.
pub type HostCallbacksHandle = Rc<RefCell<dyn HostCallbacks>>;

#[cfg(test)]
struct DummyHost;

#[cfg(test)]
impl HostCallbacks for DummyHost {
    fn schedule_timer(&mut self, _delay_ms: f64, _repeat: bool) -> u32 {
        0
    }

    fn clear_timer(&mut self, _id: u32) {}

    fn enqueue_fetch(
        &mut self,
        _destination: FetchDestination,
        _url: String,
        _method: String,
        _headers: Vec<(String, String)>,
        _body: Option<Vec<u8>>,
    ) -> u32 {
        0
    }

    fn console_call(&mut self, _kind: String, _args: Vec<JsValue>) {}
}

#[cfg(test)]
pub(crate) fn test_host() -> HostCallbacksHandle {
    Rc::new(RefCell::new(DummyHost))
}
