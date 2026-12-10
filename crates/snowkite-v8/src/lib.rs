#![forbid(unsafe_code)]

mod bridge;
mod dom_shim;
mod error;
mod host_callbacks;
mod host_contract;
mod isolate;
mod snapshot;
mod snapshot_gate;
mod text_decoder;
mod value;

pub use dom_shim::{InitialPageState, JsStorageOp, PageLifecycleEvent};
pub use error::EvalError;
pub use host_callbacks::{HostCallbacks, HostCallbacksHandle};
pub use host_contract::RuntimeHooks;
pub use isolate::JsRuntime;
pub use kitesurf_core::{DocScanner, DomHandle};
pub use snapshot::{create_js_snapshot, init_v8, DOM_SHIM_SNAPSHOT};
pub use value::{JsCallArg, JsValue};
