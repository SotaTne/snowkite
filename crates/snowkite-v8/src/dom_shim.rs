//! `dom-shim` bootstrap specification and domain data types shared between
//! Rust and `js/dom-shim-bundle`.
//!
//! This is a pure leaf module (no `impl JsRuntime`, no V8 FFI) so both
//! `host_contract` and `isolate` can depend on it without cycles.

use snowkite_state::StorageKind;

/// One-shot global function registered in the V8 Startup Snapshot and invoked
/// once per isolate to wire `dom-shim` + Web API extensions.
pub(crate) const BOOTSTRAP_HOOK: &str = "__snowkiteBootstrapDom";

/// Initial page state passed to `bootstrapDom(core, opts)` (`BootstrapOpts` in
/// `js/dom-shim-bundle/src/globals.ts`).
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

    pub(crate) fn string_entries(&self) -> [(&'static str, &str); 2] {
        [
            ("pageUrl", &self.page_url),
            ("initialCookieString", &self.initial_cookie_string),
        ]
    }

    pub(crate) fn pair_entries(&self) -> [(&'static str, &[(String, String)]); 2] {
        [
            ("initialLocalStorage", &self.initial_local_storage),
            ("initialSessionStorage", &self.initial_session_storage),
        ]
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
