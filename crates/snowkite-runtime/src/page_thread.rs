//! Dedicated OS thread owning one page's V8 isolate.
//!
//! `v8::OwnedIsolate` enters its thread when created and exits when dropped,
//! so a thread can only use the isolate it created last and must drop
//! isolates in reverse creation order. Giving every page its own thread keeps
//! one isolate per thread, so pages can be used and closed in any order.

use std::cell::Cell;
use std::panic::resume_unwind;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use snowkite_v8::{JsRuntime, PageHooks};

use crate::error::RuntimeResult;
use crate::host::PageHostHandle;

/// Page state that lives on the page thread alongside its isolate.
pub(crate) struct PageCore {
    pub(crate) runtime: JsRuntime,
    pub(crate) host: PageHostHandle,
}

impl PageCore {
    pub(crate) fn hooks(&mut self) -> PageHooks<'_> {
        self.runtime
            .hooks()
            .expect("Page boots the DOM shim before construction")
    }
}

type Task = Box<dyn FnOnce(&mut PageCore) + Send>;

/// Handle to the thread running one [`PageCore`].
pub(crate) struct PageThread {
    tasks: Option<mpsc::Sender<Task>>,
    handle: Cell<Option<JoinHandle<()>>>,
}

impl PageThread {
    /// Start a page thread, build its [`PageCore`] there, and return `init`'s
    /// extra output to the caller.
    pub(crate) fn spawn<R, F>(init: F) -> RuntimeResult<(Self, R)>
    where
        R: Send + 'static,
        F: FnOnce() -> RuntimeResult<(PageCore, R)> + Send + 'static,
    {
        let (task_tx, task_rx) = mpsc::channel::<Task>();
        let (init_tx, init_rx) = mpsc::sync_channel(1);
        let handle = thread::Builder::new()
            .name("snowkite-page".into())
            .spawn(move || {
                let mut core = match init() {
                    Ok((core, output)) => {
                        let _ = init_tx.send(Ok(output));
                        core
                    }
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };
                for task in task_rx {
                    task(&mut core);
                }
            })
            .expect("failed to spawn page thread");

        let thread = Self {
            tasks: Some(task_tx),
            handle: Cell::new(Some(handle)),
        };
        match init_rx.recv() {
            Ok(Ok(output)) => Ok((thread, output)),
            Ok(Err(err)) => Err(err),
            Err(_) => thread.propagate_panic(),
        }
    }

    /// Run `f` on the page thread and wait for its result.
    pub(crate) fn call<R, F>(&self, f: F) -> R
    where
        R: Send + 'static,
        F: FnOnce(&mut PageCore) -> R + Send + 'static,
    {
        let (result_tx, result_rx) = mpsc::sync_channel(1);
        let task: Task = Box::new(move |core| {
            let _ = result_tx.send(f(core));
        });
        let sent = self
            .tasks
            .as_ref()
            .is_some_and(|tasks| tasks.send(task).is_ok());
        if sent {
            if let Ok(result) = result_rx.recv() {
                return result;
            }
        }
        self.propagate_panic()
    }

    /// Re-raise the page thread's panic on the calling thread.
    fn propagate_panic(&self) -> ! {
        match self.handle.take().map(JoinHandle::join) {
            Some(Err(payload)) => resume_unwind(payload),
            _ => panic!("page thread stopped unexpectedly"),
        }
    }
}

impl Drop for PageThread {
    fn drop(&mut self) {
        // Closing the task channel ends the thread, which drops the isolate there.
        drop(self.tasks.take());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
