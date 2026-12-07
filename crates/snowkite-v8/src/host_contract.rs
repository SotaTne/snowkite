//! Single source of truth for the private JS <-> Rust bootstrap & hook contract.
//!
//! Declaring every hook once in [`define_runtime_hooks!`] generates both:
//! - [`RuntimeHook`]: the exhaustive hook enum verified 1-to-1 against JS
//!   `SnowkiteRuntimeHooks` by [`tests::dom_shim_runtime_hooks_match_rust_contract_exactly`].
//! - [`RuntimeHooks`]: zero-boilerplate typed Rust -> JS call methods accessible
//!   directly via `JsRuntime::hooks()` and `Page::hooks()`.

pub(crate) mod conv;

use snowkite_state::StorageKind;

use crate::error::EvalError;
use crate::fetch::FetchResponse;
use crate::isolate::JsRuntime;

/// One-shot global function registered in the V8 Startup Snapshot and invoked
/// once per isolate to wire `dom-shim` + Web API extensions.
pub(crate) const BOOTSTRAP_HOOK: &str = "__snowkiteBootstrapDom";

/// Options passed to Kitesurf's `buildDocument(core, opts)` and Web Storage bootstrap.
#[derive(Debug, Clone, Default)]
pub struct DomShimOptions {
    pub page_url: String,
    pub initial_cookie_string: String,
    pub initial_local_storage: Vec<(String, String)>,
    pub initial_session_storage: Vec<(String, String)>,
}

impl DomShimOptions {
    pub fn for_url(page_url: impl Into<String>) -> Self {
        Self {
            page_url: page_url.into(),
            ..Self::default()
        }
    }
}

/// A single mutation recorded from JS `localStorage` / `sessionStorage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsStorageOp {
    Set {
        kind: StorageKind,
        key: String,
        value: String,
    },
    Remove {
        kind: StorageKind,
        key: String,
    },
    Clear {
        kind: StorageKind,
    },
}

/// Typed document lifecycle event emitted from `dom-shim` (e.g. `document.close()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageLifecycleEvent {
    DomContentLoaded,
    Load,
}

impl PageLifecycleEvent {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DomContentLoaded => "DOMContentLoaded",
            Self::Load => "load",
        }
    }
}

/// Typed view over the private Rust -> JS runtime hooks retained by a [`JsRuntime`].
pub struct RuntimeHooks<'a> {
    runtime: &'a mut JsRuntime,
}

impl RuntimeHooks<'_> {
    /// Resolve a pending `fetch()` promise with `response` and flush V8 microtasks.
    pub fn resolve_fetch(&mut self, id: u32, response: FetchResponse) -> Result<(), EvalError> {
        self.resolve_fetch_raw(
            id,
            response.status,
            &response.status_text,
            &response.url,
            &response.headers,
            response.body,
        )
    }
}

impl JsRuntime {
    /// Access the typed private Rust -> JS runtime hooks for this isolate.
    pub fn hooks(&mut self) -> RuntimeHooks<'_> {
        RuntimeHooks { runtime: self }
    }
}

macro_rules! define_runtime_hooks {
    (@ret) => { () };
    (@ret $ret:ty) => { $ret };
    (
        $(
            $(#[$meta:meta])*
            $vis:vis fn $method:ident ( $($arg:ident : $arg_ty:ty),* $(,)? ) $(-> $ret:ty)?
                as $variant:ident ($js_name:literal);
        )*
    ) => {
        /// Private Rust -> JS hooks returned by `bootstrapDom(core, opts)` and retained
        /// on `V8Context.hooks` (invisible to page scripts).
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum RuntimeHook {
            $($variant,)*
        }

        impl RuntimeHook {
            /// Complete list of hooks expected from `bootstrapDom`.
            #[cfg(test)]
            pub(crate) const ALL: &[Self] = &[
                $(Self::$variant,)*
            ];

            pub(crate) const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $js_name,)*
                }
            }
        }

        impl RuntimeHooks<'_> {
            $(
                $(#[$meta])*
                $vis fn $method(
                    &mut self,
                    $($arg: $arg_ty),*
                ) -> Result<define_runtime_hooks!(@ret $($ret)?), EvalError> {
                    self.runtime.call_hook(RuntimeHook::$variant, ($($arg,)*))
                }
            )*
        }
    };
}

define_runtime_hooks! {
    /// Drain raw `document.cookie = "..."` writes queued by page scripts.
    pub fn drain_cookie_writes() -> Vec<String> as DrainCookieWrites("drainCookieWrites");

    /// Replace the script-visible `document.cookie` snapshot inside `dom-shim`.
    pub fn set_cookie_string(cookie_string: &str) as SetCookieString("setCookieString");

    /// Drain Web Storage mutations recorded from `localStorage` / `sessionStorage`.
    pub fn drain_storage_ops() -> Vec<JsStorageOp> as DrainStorageOps("drainStorageOps");

    /// Drain document lifecycle events recorded by `dom-shim` (e.g. `document.close()`).
    pub fn drain_lifecycle_events() -> Vec<PageLifecycleEvent>
        as DrainLifecycleEvents("drainLifecycleEvents");

    /// Invoke a scheduled timer callback by ID and flush V8 microtasks.
    pub(crate) fn invoke_timer(id: u32, keep_callback: bool) as InvokeTimer("invokeTimer");

    /// Resolve a pending `fetch()` promise with raw response fields.
    pub(crate) fn resolve_fetch_raw(
        id: u32,
        status: u16,
        status_text: &str,
        url: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) as ResolveFetch("resolveFetch");

    /// Reject a pending `fetch()` promise with a `TypeError(error)` and flush V8 microtasks.
    pub fn reject_fetch(id: u32, error: &str) as RejectFetch("rejectFetch");
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::{DomHandle, JsRuntime};

    #[test]
    fn dom_shim_runtime_hooks_match_rust_contract_exactly() {
        let dom = DomHandle::new("<html><body></body></html>", "https://contract.test/");
        let mut rt = JsRuntime::with_dom_shim(dom).expect("bootstrap should succeed");

        let entries = rt.runtime_hook_entries();
        for (name, is_fn) in &entries {
            assert!(is_fn, "runtime hook `{name}` must be a JS function");
        }

        let actual: BTreeSet<String> = entries.into_iter().map(|(name, _)| name).collect();
        let expected: BTreeSet<String> = RuntimeHook::ALL
            .iter()
            .map(|h| h.name().to_string())
            .collect();

        assert_eq!(
            actual, expected,
            "JS SnowkiteRuntimeHooks keys must match Rust RuntimeHook::ALL with zero drift"
        );
    }
}
