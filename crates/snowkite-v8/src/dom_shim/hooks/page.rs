use crate::dom_shim::{JsStorageOp, PageLifecycleEvent};
use crate::v8_context::V8Context;
use crate::EvalError;

#[cfg(test)]
mod tests;

/// Borrows the V8 context and the page's captured hooks for each call.
pub struct PageHooks<'a> {
    context: &'a mut V8Context,
    handles: &'a PageHookHandles,
}

impl<'a> PageHooks<'a> {
    pub(crate) fn new(context: &'a mut V8Context, handles: &'a PageHookHandles) -> Self {
        Self { context, handles }
    }
}

declare_hooks! {
    handles: pub(crate) PageHookHandles;

    impl PageHooks<'_> {
        /// Drain raw cookie writes queued by page scripts.
        pub fn drain_cookie_writes(&mut self) -> Result<Vec<String>, EvalError> as "drainCookieWrites";

        /// Replace the script-visible document.cookie snapshot.
        pub fn set_cookie_string(&mut self, cookie_string: &str) -> Result<(), EvalError> as "setCookieString";

        /// Drain Web Storage mutations recorded by page scripts.
        pub fn drain_storage_ops(&mut self) -> Result<Vec<JsStorageOp>, EvalError> as "drainStorageOps";

        /// Drain document lifecycle events recorded by the DOM shim.
        pub fn drain_lifecycle_events(
            &mut self,
        ) -> Result<Vec<PageLifecycleEvent>, EvalError> as "drainLifecycleEvents";

        /// Return the URLs of static iframe owners in document order.
        pub fn static_iframe_urls(&mut self) -> Result<Vec<String>, EvalError> as "staticIframeUrls";

        /// Install the fetched document for a static iframe owner.
        pub fn install_iframe_content(
            &mut self,
            index: u32,
            url: &str,
            content_type: &str,
            body: Vec<u8>,
        ) -> Result<(), EvalError> as "installIframeContent";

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
