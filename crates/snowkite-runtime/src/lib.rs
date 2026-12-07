//! Runtime-agnostic native browser core for Snowkite.
//!
//! Coordinates HTTP navigation over [`snowkite_io::HttpTransport`], RFC 6265
//! cookie policy over [`snowkite_state::StateProvider`], `dom-shim` V8 Startup
//! Snapshot boot, classic `<script>` execution, and the [`snowkite_io::Clock`]-driven
//! async event loop.

#![forbid(unsafe_code)]

mod browser;
pub mod cookies;
mod error;
pub mod event_loop;
mod page;
mod scripts;

pub use browser::Browser;
pub use error::{RuntimeError, RuntimeResult};
pub use event_loop::{run_until_idle, EventLoopOptions, EventLoopReport};
pub use page::Page;
pub use snowkite_v8::{ConsoleMessage, JsCallArg, JsValue, PageLifecycleEvent, RuntimeHooks};
