//! Native browser runtime for Snowkite.
//!
//! Coordinates HTTP navigation (`reqwest`), RFC 6265 cookie policy over a
//! caller-supplied [`snowkite_state::StateProvider`], `dom-shim` V8 Startup
//! Snapshot boot, and classic `<script>` execution.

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
