#![forbid(unsafe_code)]

mod bridge;
mod console;
mod dom_shim;
mod error;
mod fetch;
mod host_contract;
mod isolate;
mod snapshot;
mod snapshot_gate;
mod timers;
mod value;

pub use console::ConsoleMessage;
pub use dom_shim::{DomShimOptions, JsStorageOp, PageLifecycleEvent};
pub use error::EvalError;
pub use fetch::{FetchRequest, FetchResponse};
pub use host_contract::RuntimeHooks;
pub use isolate::JsRuntime;
pub use kitesurf_core::{DocScanner, DomHandle};
pub use snapshot::{create_js_snapshot, init_v8, DOM_SHIM_SNAPSHOT};
pub use value::{JsCallArg, JsValue};
