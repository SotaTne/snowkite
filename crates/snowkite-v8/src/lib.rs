#![forbid(unsafe_code)]

mod bridge;
mod error;
mod host_callbacks;
mod host_contract;
mod isolate;
mod snapshot;
mod snapshot_gate;
mod value;

pub use error::EvalError;
pub use host_callbacks::{HostCallbacks, HostCallbacksHandle, NoopHost};
pub use host_contract::{DomShimOptions, JsStorageOp, PageLifecycleEvent, RuntimeHooks};
pub use isolate::JsRuntime;
pub use kitesurf_core::{DocScanner, DomHandle};
pub use snapshot::{create_js_snapshot, init_v8, DOM_SHIM_SNAPSHOT};
pub use value::{JsCallArg, JsValue};
