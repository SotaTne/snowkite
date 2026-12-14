#![forbid(unsafe_code)]

mod bridge;
mod dom_shim;
mod error;
mod host_callbacks;
mod isolate;
mod snapshot;
mod snapshot_gate;
mod text_decoder;
mod v8_context;
mod value;

pub use dom_shim::hooks::PageHooks as RuntimeHooks;
pub use dom_shim::hooks::{PageHooks, TaskHooks};
pub use dom_shim::runtime::PageRuntime;
pub use dom_shim::{InitialPageState, JsStorageOp, PageLifecycleEvent};
pub use error::EvalError;
pub use host_callbacks::{FetchDestination, HostCallbacks, HostCallbacksHandle};
pub use isolate::JsRuntime;
pub use kitesurf_core::{DocScanner, DomHandle};
pub use snapshot::{init_v8, DOM_SHIM_SNAPSHOT};
pub use value::{JsCallArg, JsValue};
