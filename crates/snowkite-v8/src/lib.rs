#![forbid(unsafe_code)]

mod bridge;
mod isolate;

pub use isolate::{init_v8, EvalError, JsRuntime};
pub use kitesurf_core::DomHandle;
