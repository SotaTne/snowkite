//! Per-execution host callback implementation owning the browser task queues
//! (`TimerQueue`, `FetchQueue`, `ConsoleQueue`).

use std::cell::RefCell;
use std::rc::Rc;

use snowkite_v8::{HostCallbacks, JsValue};

use crate::console::{ConsoleMessage, ConsoleQueue};
use crate::fetch::{FetchQueue, FetchRequest};
use crate::timers::TimerQueueHandle;

/// Owns all JS -> Rust queues for a single execution environment and implements
/// [`snowkite_v8::HostCallbacks`].
#[derive(Default)]
pub(crate) struct TaskHost {
    timers: TimerQueueHandle,
    fetches: FetchQueue,
    console: ConsoleQueue,
}

pub(crate) type TaskHostHandle = Rc<RefCell<TaskHost>>;

impl TaskHost {
    pub(crate) fn new_handle() -> TaskHostHandle {
        Rc::new(RefCell::new(Self::default()))
    }

    pub(crate) fn timers(&self) -> TimerQueueHandle {
        Rc::clone(&self.timers)
    }

    pub(crate) fn next_timer_delay_ms(&self) -> Option<u64> {
        self.timers.borrow().next_delay_ms()
    }

    pub(crate) fn has_pending_fetches(&self) -> bool {
        self.fetches.has_pending()
    }

    pub(crate) fn drain_fetch_requests(&mut self) -> Vec<FetchRequest> {
        self.fetches.drain_pending()
    }

    pub(crate) fn drain_console_messages(&mut self) -> Vec<ConsoleMessage> {
        self.console.drain()
    }
}

impl HostCallbacks for TaskHost {
    fn schedule_timer(&mut self, delay_ms: f64, repeat: bool) -> u32 {
        self.timers.borrow_mut().schedule(delay_ms, repeat)
    }

    fn clear_timer(&mut self, id: u32) {
        self.timers.borrow_mut().clear(id);
    }

    fn enqueue_fetch(
        &mut self,
        destination: snowkite_v8::FetchDestination,
        url: String,
        method: String,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
    ) -> u32 {
        self.fetches
            .enqueue(destination, url, method, headers, body)
    }

    fn console_call(&mut self, kind: String, args: Vec<JsValue>) {
        self.console.push(kind, args);
    }
}
