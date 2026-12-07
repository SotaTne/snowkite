//! Host callback trait for JS -> Rust runtime requests (timers, fetch, console).
//!
//! `snowkite-v8` defines only this pure trait; concrete task queues
//! (`TimerQueue`, `FetchQueue`, `ConsoleQueue`) live in `snowkite-runtime`.

use std::cell::RefCell;
use std::rc::Rc;

use crate::value::JsValue;

/// Receiver for JS -> Rust host requests forwarded by `HostCore` in `bridge.rs`.
pub trait HostCallbacks {
    fn schedule_timer(&mut self, delay_ms: f64, repeat: bool) -> u32;

    fn clear_timer(&mut self, id: u32);

    fn enqueue_fetch(
        &mut self,
        url: String,
        method: String,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
    ) -> u32;

    fn console_call(&mut self, kind: String, args: Vec<JsValue>);
}

/// Shared handle stored in the V8 isolate slot when a runtime host is attached.
pub type HostCallbacksHandle = Rc<RefCell<dyn HostCallbacks>>;
