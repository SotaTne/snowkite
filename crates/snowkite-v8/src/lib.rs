#![forbid(unsafe_code)]

mod bridge;
mod dom_shim;
mod error;
mod isolate;
mod snapshot;

pub use dom_shim::{DomShimOptions, JsStorageOp};
pub use error::EvalError;
pub use isolate::{init_v8, JsRuntime};
pub use kitesurf_core::DomHandle;
pub use snapshot::{create_js_snapshot, DOM_SHIM_SNAPSHOT};
