#![forbid(unsafe_code)]

mod bridge;
mod isolate;
mod snapshot;

pub use isolate::{init_v8, EvalError, JsRuntime};
pub use kitesurf_core::DomHandle;
pub use snapshot::create_js_snapshot;
