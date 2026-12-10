use crate::dom_shim::{JsStorageOp, PageLifecycleEvent};

declare_hooks! {
    pub PageHooks, PageHookFunctions, "PageHooks";

    /// Drain raw cookie writes queued by page scripts.
    pub fn drain_cookie_writes() -> Vec<String> => "drainCookieWrites", Vec::new();

    /// Replace the script-visible document.cookie snapshot.
    pub fn set_cookie_string(cookie_string: &str) -> () => "setCookieString", ();

    /// Drain Web Storage mutations recorded by page scripts.
    pub fn drain_storage_ops() -> Vec<JsStorageOp> => "drainStorageOps", Vec::new();

    /// Drain document lifecycle events recorded by the DOM shim.
    pub fn drain_lifecycle_events() -> Vec<PageLifecycleEvent> => "drainLifecycleEvents", Vec::new();

    /// Invoke a scheduled timer callback by ID and flush V8 microtasks.
    pub fn invoke_timer(id: u32, keep_callback: bool) -> () => "invokeTimer", ();

    /// Resolve a pending fetch promise with response fields.
    pub fn resolve_fetch(
        id: u32,
        status: u16,
        status_text: &str,
        url: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> () => "resolveFetch", ();

    /// Reject a pending fetch promise with a TypeError.
    pub fn reject_fetch(id: u32, error: &str) -> () => "rejectFetch", ();
}
