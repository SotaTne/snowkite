//! Dedicated OS thread owning one V8 isolate.
//!
//! `v8::OwnedIsolate` enters its thread when created and exits when dropped,
//! so a thread can only use the isolate it created last and must drop
//! isolates in reverse creation order. One isolate per thread lets callers use
//! and close independent runtimes in any order.

use std::cell::Cell;
use std::panic::resume_unwind;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use crate::error::RuntimeResult;

type Task<C> = Box<dyn FnOnce(&mut C) + Send>;

/// Handle to the thread running one isolate and its state.
pub(crate) struct ExecutionThread<C> {
    tasks: Option<mpsc::Sender<Task<C>>>,
    handle: Cell<Option<JoinHandle<()>>>,
}

impl<C: 'static> ExecutionThread<C> {
    /// Start an execution thread, build its state there, and return `init`'s
    /// extra output to the caller.
    pub(crate) fn spawn<R, F>(init: F) -> RuntimeResult<(Self, R)>
    where
        R: Send + 'static,
        F: FnOnce() -> RuntimeResult<(C, R)> + Send + 'static,
    {
        let (task_tx, task_rx) = mpsc::channel::<Task<C>>();
        let (init_tx, init_rx) = mpsc::sync_channel(1);
        let handle = thread::Builder::new()
            .name("snowkite-execution".into())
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
            .expect("failed to spawn execution thread");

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

    /// Run `f` on the execution thread and wait for its result.
    pub(crate) fn call<R, F>(&self, f: F) -> R
    where
        R: Send + 'static,
        F: FnOnce(&mut C) -> R + Send + 'static,
    {
        let (result_tx, result_rx) = mpsc::sync_channel(1);
        let task: Task<C> = Box::new(move |core| {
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

    /// Re-raise the execution thread's panic on the calling thread.
    fn propagate_panic(&self) -> ! {
        match self.handle.take().map(JoinHandle::join) {
            Some(Err(payload)) => resume_unwind(payload),
            _ => panic!("execution thread stopped unexpectedly"),
        }
    }
}

impl<C> Drop for ExecutionThread<C> {
    fn drop(&mut self) {
        // Closing the task channel ends the thread, which drops the isolate there.
        drop(self.tasks.take());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn non_send_state_is_created_used_and_dropped_on_the_execution_thread() {
        struct State(mpsc::Sender<thread::ThreadId>);
        impl Drop for State {
            fn drop(&mut self) {
                self.0.send(thread::current().id()).unwrap();
            }
        }

        let (tx, rx) = mpsc::channel();
        let (executor, owner) =
            ExecutionThread::spawn(move || Ok((Rc::new(State(tx)), thread::current().id())))
                .unwrap();
        assert_ne!(owner, thread::current().id());
        assert_eq!(owner, executor.call(|_| thread::current().id()));
        drop(executor);
        assert_eq!(owner, rx.try_recv().unwrap());
    }
}
