//! Native browser runtime for Snowkite.
//!
//! Coordinates HTTP navigation (`reqwest`), RFC 6265 cookie policy over a
//! caller-supplied [`snowkite_state::StateProvider`], `dom-shim` V8 Startup
//! Snapshot boot, and classic `<script>` execution.

#![forbid(unsafe_code)]

mod browser;
pub mod cookies;
mod error;
mod page;

pub use browser::Browser;
pub use error::{RuntimeError, RuntimeResult};
pub use page::Page;

#[cfg(test)]
pub(crate) fn test_dom_shim_snapshot() -> Vec<u8> {
    use std::sync::OnceLock;

    static SNAPSHOT: OnceLock<Vec<u8>> = OnceLock::new();
    SNAPSHOT
        .get_or_init(|| {
            let bundle_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../js/dom-shim-bundle/dist/dom-shim.bundle.js");
            let bundle_js = std::fs::read_to_string(&bundle_path).unwrap_or_else(|e| {
                panic!(
                    "missing dom-shim bundle at {} ({e}); run `pnpm --dir js/dom-shim-bundle run build`",
                    bundle_path.display()
                )
            });
            snowkite_v8::create_js_snapshot(&bundle_js).expect("snapshot should succeed")
        })
        .clone()
}
