//! Runtime-agnostic I/O traits for Snowkite.
//!
//! Mirroring `snowkite-state`, this crate defines only pure traits and plain
//! data types (`HttpTransport`, `Clock`) with zero dependency on `reqwest`,
//! `tokio`, or any specific async runtime.

#![forbid(unsafe_code)]

mod clock;
mod http;

pub use clock::Clock;
pub use http::{HttpError, HttpRequest, HttpResponse, HttpTransport, StatusCode};
