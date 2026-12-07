//! Single source of truth for the private JS <-> Rust bootstrap & hook contract.
//!
//! Keeping all hook names in one enum ensures Rust only invokes contracted hooks
//! and lets unit tests assert exact 1-to-1 key parity (zero missing, zero extra)
//! against `SnowkiteRuntimeHooks` returned by `js/dom-shim-bundle/src/bootstrap.ts`.

/// One-shot global function registered in the V8 Startup Snapshot and invoked
/// once per isolate to wire `dom-shim` + Web API extensions.
pub(crate) const BOOTSTRAP_HOOK: &str = "__snowkiteBootstrapDom";

/// Private Rust -> JS hooks returned by `bootstrapDom(core, opts)` and retained
/// on `V8Context.hooks` (invisible to page scripts).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RuntimeHook {
    DrainCookieWrites,
    SetCookieString,
    DrainStorageOps,
    DrainLifecycleEvents,
    InvokeTimer,
    ResolveFetch,
    RejectFetch,
}

impl RuntimeHook {
    /// Complete list of hooks expected from `bootstrapDom`.
    #[cfg(test)]
    pub(crate) const ALL: &[Self] = &[
        Self::DrainCookieWrites,
        Self::SetCookieString,
        Self::DrainStorageOps,
        Self::DrainLifecycleEvents,
        Self::InvokeTimer,
        Self::ResolveFetch,
        Self::RejectFetch,
    ];

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::DrainCookieWrites => "drainCookieWrites",
            Self::SetCookieString => "setCookieString",
            Self::DrainStorageOps => "drainStorageOps",
            Self::DrainLifecycleEvents => "drainLifecycleEvents",
            Self::InvokeTimer => "invokeTimer",
            Self::ResolveFetch => "resolveFetch",
            Self::RejectFetch => "rejectFetch",
        }
    }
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
