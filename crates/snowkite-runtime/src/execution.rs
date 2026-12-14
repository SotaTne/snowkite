//! Operations shared by environments with JavaScript timers and Fetch.
use std::time::Duration;

use snowkite_v8::{HostCallbacksHandle, TaskHooks};

use crate::console::ConsoleMessage;
use crate::error::RuntimeResult;
use crate::execution_thread::ExecutionThread;
use crate::fetch::{FetchRequest, FetchResponse};
use crate::host::{TaskHost, TaskHostHandle};

pub(crate) trait TaskRuntime {
    fn task_hooks(&mut self) -> TaskHooks<'_>;
}

pub(crate) struct ExecutionCore<R> {
    pub(crate) runtime: R,
    host: TaskHostHandle,
}

pub(crate) type Execution<R> = ExecutionThread<ExecutionCore<R>>;

impl<R: TaskRuntime + 'static> Execution<R> {
    pub(crate) fn start<T: Send + 'static>(
        init: impl FnOnce(HostCallbacksHandle) -> RuntimeResult<(R, T)> + Send + 'static,
    ) -> RuntimeResult<(Self, T)> {
        Self::spawn(move || {
            let host = TaskHost::new_handle();
            let (runtime, output) = init(host.clone())?;
            Ok((ExecutionCore { runtime, host }, output))
        })
    }

    /// Return the remaining delay until the next scheduled timer, or `None` if idle.
    pub(crate) fn next_timer_delay(&self) -> Option<Duration> {
        self.call(|core| core.host.borrow().next_timer_delay_ms())
            .map(Duration::from_millis)
    }

    pub(crate) fn advance_timers_with_limit(
        &mut self,
        duration: Duration,
        max_tasks: usize,
    ) -> RuntimeResult<usize> {
        let delta_ms = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        self.call(move |core| {
            let timers = core.host.borrow().timers();
            let mut hooks = core.runtime.task_hooks();
            Ok(crate::timers::advance(
                &timers,
                delta_ms,
                max_tasks,
                |due| hooks.invoke_timer(due.id, due.keep_callback),
            )?)
        })
    }

    /// Return `true` if scripts have queued at least one un-drained `fetch()` request.
    pub(crate) fn has_pending_fetches(&self) -> bool {
        self.call(|core| core.host.borrow().has_pending_fetches())
    }

    /// Drain all outbound `fetch()` requests queued by scripts in FIFO order.
    pub(crate) fn drain_fetch_requests(&self) -> Vec<FetchRequest> {
        self.call(|core| core.host.borrow_mut().drain_fetch_requests())
    }

    /// Resolve the runtime's pending `fetch()` promise `id` with `response`.
    pub(crate) fn resolve_fetch(&mut self, id: u32, response: FetchResponse) -> RuntimeResult<()> {
        self.call(move |core| {
            Ok(core.runtime.task_hooks().resolve_fetch(
                id,
                response.status,
                &response.status_text,
                &response.url,
                &response.headers,
                response.body,
            )?)
        })
    }

    /// Reject the runtime's pending `fetch()` promise `id` with a `TypeError`.
    pub(crate) fn reject_fetch(&mut self, id: u32, message: &str) -> RuntimeResult<()> {
        let message = message.to_owned();
        self.call(move |core| Ok(core.runtime.task_hooks().reject_fetch(id, &message)?))
    }

    /// Drain all `console.*` messages emitted by scripts in FIFO order.
    pub(crate) fn drain_console_messages(&self) -> Vec<ConsoleMessage> {
        self.call(|core| core.host.borrow_mut().drain_console_messages())
    }
}
