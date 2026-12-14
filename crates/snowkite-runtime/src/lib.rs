//! Runtime-agnostic native browser core for Snowkite.
//!
//! Coordinates HTTP navigation over [`snowkite_io::HttpTransport`], RFC 6265
//! cookie policy over [`snowkite_state::StateProvider`], `dom-shim` V8 Startup
//! Snapshot boot, classic `<script>` execution, per-page task queues
//! (`timers`, `fetch`, `console`), and the [`snowkite_io::Clock`]-driven async
//! event loop.

#![forbid(unsafe_code)]

mod browser;
mod console;
pub mod cookies;
mod error;
pub mod event_loop;
mod execution;
mod execution_thread;
mod fetch;
mod frame_policy;
mod host;
mod page;
mod scripts;
mod timers;

pub use browser::Browser;
pub use console::ConsoleMessage;
pub use error::{RuntimeError, RuntimeResult};
pub use event_loop::{run_until, run_until_idle, EventLoopOptions, EventLoopReport};
pub use fetch::{FetchRequest, FetchResponse};
pub use page::Page;
pub use snowkite_v8::{JsCallArg, JsValue, PageLifecycleEvent};
