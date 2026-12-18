use crate::v8_context::V8Context;
use crate::EvalError;

#[cfg(test)]
mod tests;

/// Borrows the V8 context and the timer and fetch hooks for each call.
pub struct TaskHooks<'a> {
    context: &'a mut V8Context,
    handles: &'a TaskHookHandles,
}

impl<'a> TaskHooks<'a> {
    pub(crate) fn new(context: &'a mut V8Context, handles: &'a TaskHookHandles) -> Self {
        Self { context, handles }
    }
}

declare_hooks! {
    handles: pub(crate) TaskHookHandles;

    impl TaskHooks<'_> {
        /// Invoke a scheduled timer callback by ID and flush V8 microtasks.
        pub fn invoke_timer(
            &mut self,
            id: u32,
            keep_callback: bool,
        ) -> Result<(), EvalError> as "invokeTimer";

        /// Resolve a pending fetch promise with response fields.
        pub fn resolve_fetch(
            &mut self,
            id: u32,
            status: u16,
            status_text: &str,
            url: &str,
            headers: &[(String, String)],
            body: Vec<u8>,
        ) -> Result<(), EvalError> as "resolveFetch";

        /// Reject a pending fetch promise with a TypeError.
        pub fn reject_fetch(&mut self, id: u32, error: &str) -> Result<(), EvalError> as "rejectFetch";
    }
}
