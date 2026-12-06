#![forbid(unsafe_code)]

mod bridge;
mod dom_shim;
mod error;
mod host_contract;
mod isolate;
mod snapshot;
mod snapshot_gate;
mod timers;

pub use dom_shim::{DomShimOptions, JsStorageOp};
pub use error::EvalError;
pub use isolate::{init_v8, JsRuntime};
pub use kitesurf_core::{DocScanner, DomHandle};
pub use snapshot::{create_js_snapshot, DOM_SHIM_SNAPSHOT};
